use std::collections::{BTreeMap, BTreeSet};

use protocol::HistoryItem;
use rune::Pixels;

use crate::bridge::{Bridge, BridgeEvent, BridgeQueue, ImageDecodeKey};

use super::{DesktopApp, image_content_hash};

pub(super) const MAX_SESSION_IMAGE_PIXELS: usize = 32;
pub(super) const MAX_SESSION_IMAGE_BYTES: usize = 24 * 1024 * 1024;
const INITIAL_SESSION_IMAGE_PREFETCH: usize = 8;
const MAX_INFLIGHT_SESSION_IMAGES: usize = 6;
const MAX_DRAFT_THUMB_PIXELS: usize = 24;
const MAX_DRAFT_THUMB_BYTES: usize = 4 * 1024 * 1024;
const MAX_LIGHTBOX_PIXELS: usize = 1;
const MAX_LIGHTBOX_BYTES: usize = 16 * 1024 * 1024;

pub(super) const INLINE_IMAGE_MAX_SIDE: u32 = 512;
pub(super) const DRAFT_THUMB_MAX_SIDE: u32 = 256;
pub(super) const LIGHTBOX_IMAGE_MAX_SIDE: u32 = 1600;

fn rgba_bytes(width: u32, height: u32) -> usize {
    (width as usize).saturating_mul(height as usize).saturating_mul(4)
}

#[derive(Debug)]
pub(crate) struct LruMap<K, V> {
    entries: BTreeMap<K, V>,
    sizes: BTreeMap<K, usize>,
    order: Vec<K>,
    total_bytes: usize,
}

impl<K, V> Default for LruMap<K, V> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            sizes: BTreeMap::new(),
            order: Vec::new(),
            total_bytes: 0,
        }
    }
}

impl<K: Ord + Clone, V> LruMap<K, V> {
    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.entries.get(key)
    }

    pub(crate) fn contains_key(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    pub(crate) fn as_map(&self) -> &BTreeMap<K, V> {
        &self.entries
    }

    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub(crate) fn touch(&mut self, key: &K) {
        if self.order.last().is_some_and(|last| last == key) {
            return;
        }
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            let entry = self.order.remove(pos);
            self.order.push(entry);
        }
    }

    pub(crate) fn remove(&mut self, key: &K) -> bool {
        let removed = self.entries.remove(key).is_some();
        if removed {
            if let Some(pos) = self.order.iter().position(|k| k == key) {
                self.order.remove(pos);
            }
            if let Some(b) = self.sizes.remove(key) {
                self.total_bytes = self.total_bytes.saturating_sub(b);
            }
        }
        removed
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.sizes.clear();
        self.order.clear();
        self.total_bytes = 0;
    }

    pub(crate) fn insert_with_budget(
        &mut self,
        key: &K,
        value: V,
        bytes: usize,
        max_entries: usize,
        max_bytes: usize,
        mut protected: impl FnMut(&K) -> bool,
    ) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        if let Some(prev_bytes) = self.sizes.insert(key.clone(), bytes) {
            self.total_bytes = self.total_bytes.saturating_sub(prev_bytes);
        }
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.entries.insert(key.clone(), value);
        self.order.push(key.clone());

        self.evict_over_budget(max_entries, max_bytes, |k| k == key || protected(k));
    }

    pub(crate) fn evict_over_budget(
        &mut self,
        max_entries: usize,
        max_bytes: usize,
        mut protected: impl FnMut(&K) -> bool,
    ) {
        while self.entries.len() > max_entries || self.total_bytes > max_bytes {
            let victim = self
                .order
                .iter()
                .position(|k| !protected(k))
                .or_else(|| (self.entries.len() > max_entries).then_some(0));
            let Some(pos) = victim else {
                break;
            };
            let oldest = self.order.remove(pos);
            self.entries.remove(&oldest);
            if let Some(b) = self.sizes.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(b);
            }
        }
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        self.entries.retain(|k, _| keep(k));
        self.order.retain(|k| self.entries.contains_key(k));
        self.sizes.retain(|k, _| self.entries.contains_key(k));
        self.total_bytes = self.sizes.values().copied().sum();
    }
}

#[derive(Default)]
pub struct ImageCacheUi {
    pub(crate) session_pixels: LruMap<(String, String), Pixels>,
    pub(crate) draft_thumbs: LruMap<u64, Pixels>,
    pub(crate) lightbox_pixels: LruMap<ImageDecodeKey, Pixels>,
    pub(crate) pending_decode_keys: BTreeSet<ImageDecodeKey>,
    pub(crate) failed_decode_keys: BTreeSet<ImageDecodeKey>,
    pub(crate) visible_image_slots: BTreeSet<(String, String, String)>,
    pub(crate) intersection_seen: bool,
}

impl ImageCacheUi {
    pub fn session_pixels_map(&self) -> &BTreeMap<(String, String), Pixels> {
        self.session_pixels.as_map()
    }

    pub fn session_pixels(&self, key: &(String, String)) -> Option<&Pixels> {
        self.session_pixels.get(key)
    }

    pub fn session_pixel_bytes(&self) -> usize {
        self.session_pixels.total_bytes()
    }

    pub fn lightbox_pixels(&self, key: &ImageDecodeKey) -> Option<&Pixels> {
        self.lightbox_pixels.get(key)
    }

    pub fn clear_lightbox(&mut self) {
        self.lightbox_pixels.clear();
    }

    pub(crate) fn evict_key(
        &mut self,
        key: &ImageDecodeKey,
        composer: &mut crate::ui::composer::ComposerUi,
        lightbox: &mut Option<crate::ui::ImageLightboxState>,
    ) {
        match key {
            ImageDecodeKey::DraftThumb(hash) => {
                self.draft_thumbs.remove(hash);
                composer.decoded_images.remove(hash);
            }
            ImageDecodeKey::SessionInline { session_id, image_id } => {
                self.session_pixels.remove(&(session_id.clone(), image_id.clone()));
            }
            ImageDecodeKey::DraftLightbox(_) | ImageDecodeKey::SessionLightbox { .. } => {
                self.lightbox_pixels.remove(key);
                if let Some(lb) = lightbox.as_mut()
                    && &lb.key == key
                {
                    lb.pixels = None;
                }
            }
        }
    }

    pub(crate) fn evict_needs_reload(
        &mut self,
        composer: &mut crate::ui::composer::ComposerUi,
        lightbox: &mut Option<crate::ui::ImageLightboxState>,
    ) -> bool {
        let mut evicted = false;
        let stale_sessions: Vec<(String, String)> = self
            .session_pixels
            .as_map()
            .iter()
            .filter(|(_, px)| px.needs_reload())
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale_sessions {
            evicted |= self.session_pixels.remove(&key);
        }
        let stale_thumbs: Vec<u64> = self
            .draft_thumbs
            .as_map()
            .iter()
            .filter(|(_, px)| px.needs_reload())
            .map(|(k, _)| *k)
            .collect();
        for hash in stale_thumbs {
            evicted |= self.draft_thumbs.remove(&hash);
            composer.decoded_images.remove(&hash);
        }
        let stale_lightboxes: Vec<ImageDecodeKey> = self
            .lightbox_pixels
            .as_map()
            .iter()
            .filter(|(_, px)| px.needs_reload())
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale_lightboxes {
            evicted |= self.lightbox_pixels.remove(&key);
            if let Some(lb) = lightbox.as_mut()
                && lb.key == key
            {
                lb.pixels = None;
            }
        }
        evicted
    }

    fn key_needs_reload(&self, key: &ImageDecodeKey) -> bool {
        match key {
            ImageDecodeKey::DraftThumb(hash) => self.draft_thumbs.get(hash).is_some_and(Pixels::needs_reload),
            ImageDecodeKey::SessionInline { session_id, image_id } => self
                .session_pixels
                .get(&(session_id.clone(), image_id.clone()))
                .is_some_and(Pixels::needs_reload),
            ImageDecodeKey::DraftLightbox(_) | ImageDecodeKey::SessionLightbox { .. } => {
                self.lightbox_pixels.get(key).is_some_and(Pixels::needs_reload)
            }
        }
    }

    pub fn clear_session_failures(&mut self, session_id: &str) {
        self.failed_decode_keys.retain(|k| {
            !matches!(
                k,
                ImageDecodeKey::SessionInline { session_id: s, .. }
                | ImageDecodeKey::SessionLightbox { session_id: s, .. }
                if s == session_id
            )
        });
    }

    pub fn clear_all_failures(&mut self) {
        self.failed_decode_keys.clear();
    }

    pub fn clear_failure(&mut self, key: &ImageDecodeKey) {
        self.failed_decode_keys.remove(key);
    }

    pub fn reset_for_session(&mut self, next_sid: Option<&str>) {
        self.visible_image_slots.clear();
        self.intersection_seen = false;
        if let Some(sid) = next_sid {
            self.clear_session_failures(sid);
        }
    }

    pub fn trim_cold(
        &mut self,
        active_session: Option<&str>,
        active_draft_hashes: &BTreeSet<u64>,
        active_lightbox: Option<&ImageDecodeKey>,
        aggressive: bool,
    ) {
        if let Some(lb) = active_lightbox {
            self.lightbox_pixels.retain(|k| k == lb);
        } else {
            self.lightbox_pixels.clear();
        }
        self.draft_thumbs.retain(|h| active_draft_hashes.contains(h));
        if aggressive {
            let visible: BTreeSet<(String, String)> = self
                .visible_image_slots
                .iter()
                .filter(|(s, _, _)| active_session.is_none_or(|a| s == a))
                .map(|(s, _, id)| (s.clone(), id.clone()))
                .collect();
            self.session_pixels.retain(|k| visible.contains(k));
        } else {
            let visible_slots = &self.visible_image_slots;
            self.session_pixels.retain(|(s, _)| active_session == Some(s.as_str()));
            self.session_pixels.evict_over_budget(
                MAX_SESSION_IMAGE_PIXELS,
                MAX_SESSION_IMAGE_BYTES / 2,
                |(s, id)| visible_slots.iter().any(|(vs, _, vid)| vs == s && vid == id),
            );
        }
    }

    pub fn prune_sessions(&mut self, valid_sessions: &BTreeSet<&str>) {
        self.session_pixels.retain(|(s, _)| valid_sessions.contains(s.as_str()));
        self.visible_image_slots.retain(|(s, _, _)| valid_sessions.contains(s.as_str()));
        self.lightbox_pixels.retain(|k| match k {
            ImageDecodeKey::SessionLightbox { session_id, .. } => {
                valid_sessions.contains(session_id.as_str())
            }
            _ => true,
        });
        self.failed_decode_keys.retain(|k| match k {
            ImageDecodeKey::SessionInline { session_id, .. }
            | ImageDecodeKey::SessionLightbox { session_id, .. } => {
                valid_sessions.contains(session_id.as_str())
            }
            _ => true,
        });
    }

    pub fn set_slot_visible(
        &mut self,
        session_id: String,
        slot_key: String,
        image_id: String,
        visible: bool,
    ) -> bool {
        self.intersection_seen = true;
        let entry = (session_id, slot_key, image_id);
        if visible {
            self.visible_image_slots.insert(entry)
        } else {
            self.visible_image_slots.remove(&entry);
            false
        }
    }

    pub fn queue_decode(
        &mut self,
        bridge: Option<&Bridge>,
        key: ImageDecodeKey,
        data_url: &str,
        max_side: u32,
        force_retry: bool,
    ) -> bool {
        if force_retry {
            self.failed_decode_keys.remove(&key);
        } else if self.failed_decode_keys.contains(&key) {
            return false;
        }
        if let Some(bridge) = bridge
            && self.pending_decode_keys.insert(key.clone())
        {
            bridge.decode_data_url_image_async(key, data_url.to_owned(), max_side);
            return true;
        }
        false
    }

    pub fn queue_session_decode(
        &mut self,
        bridge: Option<&Bridge>,
        key: ImageDecodeKey,
        session_id: String,
        image_id: String,
        max_side: u32,
        force_retry: bool,
    ) -> bool {
        if force_retry {
            self.failed_decode_keys.remove(&key);
        } else if self.failed_decode_keys.contains(&key) {
            return false;
        }
        if let Some(bridge) = bridge
            && self.pending_decode_keys.insert(key.clone())
        {
            bridge.decode_session_image_async(key, session_id, image_id, max_side);
            return true;
        }
        false
    }
}

fn attach_gpu_reload(px: &Pixels, key: ImageDecodeKey, queue: Option<BridgeQueue>) {
    if let Some(queue) = queue {
        px.on_reload(move |_| {
            queue.push_event(BridgeEvent::ImageReloadRequested(key.clone()));
        });
    }
}

pub(super) fn sync_active_draft_thumbnails(app: &mut DesktopApp) {
    let images = &app.store.input_draft().images;
    let active_hashes: BTreeSet<u64> = images.iter().map(|img| image_content_hash(&img.data_url)).collect();
    app.composer.decoded_images.retain(|hash, _| active_hashes.contains(hash));
    for hash in active_hashes {
        if !app.composer.decoded_images.contains_key(&hash)
            && let Some(px) = app.images.draft_thumbs.get(&hash)
        {
            app.composer.decoded_images.insert(hash, px.clone());
        }
    }
}

pub(super) fn sync_decoded_images(app: &mut DesktopApp) {
    let reload_keys = std::mem::take(&mut app.store.ui.reload_image_queue);
    if !reload_keys.is_empty() {
        handle_image_reloads(app, reload_keys);
    }
    if app.store.ui.decoded_image_queue.is_empty() {
        sync_active_draft_thumbnails(app);
        return;
    }
    let valid_sessions: Option<BTreeSet<&str>> = app
        .store
        .backend
        .sync
        .bootstrap
        .as_ref()
        .map(|b| b.sessions_by_workspace.values().flatten().map(|s| s.thread_id.as_str()).collect());
    let active_draft_hashes: BTreeSet<u64> = app
        .store
        .input_draft()
        .images
        .iter()
        .map(|img| image_content_hash(&img.data_url))
        .collect();
    let bridge_queue = app.bridge.as_ref().map(|b| b.queue().clone());

    for (key, result) in std::mem::take(&mut app.store.ui.decoded_image_queue) {
        app.images.pending_decode_keys.remove(&key);
        let (w, h, rgba) = match result {
            Ok(decoded) => {
                app.images.failed_decode_keys.remove(&key);
                decoded
            }
            Err(_) => {
                if app.images.key_needs_reload(&key) {
                    app.images.evict_key(&key, &mut app.composer, &mut app.image_lightbox);
                }
                app.images.failed_decode_keys.insert(key);
                continue;
            }
        };
        let bytes = rgba_bytes(w, h);
        match key {
            ImageDecodeKey::DraftThumb(hash) => {
                if let Some(existing) = app.images.draft_thumbs.get(&hash) {
                    existing.set_gpu_only(w, h, rgba);
                    app.images.draft_thumbs.touch(&hash);
                } else {
                    let px = Pixels::from_rgba_gpu_only(w, h, rgba);
                    attach_gpu_reload(&px, ImageDecodeKey::DraftThumb(hash), bridge_queue.clone());
                    app.images.draft_thumbs.insert_with_budget(
                        &hash,
                        px,
                        bytes,
                        MAX_DRAFT_THUMB_PIXELS,
                        MAX_DRAFT_THUMB_BYTES,
                        |h| active_draft_hashes.contains(h),
                    );
                }
            }
            ImageDecodeKey::SessionInline { session_id, image_id } => {
                if valid_sessions.as_ref().is_some_and(|valid| !valid.contains(session_id.as_str())) {
                    continue;
                }
                let map_key = (session_id.clone(), image_id.clone());
                if let Some(existing) = app.images.session_pixels.get(&map_key) {
                    existing.set_gpu_only(w, h, rgba);
                    app.images.session_pixels.touch(&map_key);
                } else {
                    let px = Pixels::from_rgba_gpu_only(w, h, rgba);
                    attach_gpu_reload(
                        &px,
                        ImageDecodeKey::SessionInline { session_id, image_id },
                        bridge_queue.clone(),
                    );
                    let visible_slots = &app.images.visible_image_slots;
                    app.images.session_pixels.insert_with_budget(
                        &map_key,
                        px,
                        bytes,
                        MAX_SESSION_IMAGE_PIXELS,
                        MAX_SESSION_IMAGE_BYTES,
                        |(s, id)| visible_slots.iter().any(|(vs, _, vid)| vs == s && vid == id),
                    );
                }
            }
            ImageDecodeKey::DraftLightbox(_) | ImageDecodeKey::SessionLightbox { .. } => {
                if let ImageDecodeKey::SessionLightbox { ref session_id, .. } = key
                    && valid_sessions.as_ref().is_some_and(|valid| !valid.contains(session_id.as_str()))
                {
                    continue;
                }
                if !app.image_lightbox.as_ref().is_some_and(|lb| lb.key == key) {
                    continue;
                }
                let px = if let Some(existing) = app.images.lightbox_pixels.get(&key) {
                    existing.set_gpu_only(w, h, rgba);
                    let cloned = existing.clone();
                    app.images.lightbox_pixels.touch(&key);
                    cloned
                } else {
                    let px = Pixels::from_rgba_gpu_only(w, h, rgba);
                    attach_gpu_reload(&px, key.clone(), bridge_queue.clone());
                    let active_key = key.clone();
                    app.images.lightbox_pixels.insert_with_budget(
                        &key,
                        px.clone(),
                        bytes,
                        MAX_LIGHTBOX_PIXELS,
                        MAX_LIGHTBOX_BYTES,
                        |k| k == &active_key,
                    );
                    px
                };
                if let Some(lb) = app.image_lightbox.as_mut()
                    && lb.key == key
                {
                    lb.pixels = Some(px);
                }
            }
        }
    }
    if let Some(valid) = valid_sessions {
        app.images.prune_sessions(&valid);
    }
    sync_active_draft_thumbnails(app);
}

fn handle_image_reloads(app: &mut DesktopApp, keys: Vec<ImageDecodeKey>) {
    if app.is_window_minimized() {
        for key in keys {
            app.images.evict_key(&key, &mut app.composer, &mut app.image_lightbox);
        }
        app.images_deferred_while_minimized = true;
        return;
    }
    let active_sid = app.store.active_session_id().map(str::to_owned);
    for key in keys {
        let queued = match &key {
            ImageDecodeKey::DraftThumb(hash) => app
                .store
                .input_draft()
                .images
                .iter()
                .find(|img| image_content_hash(&img.data_url) == *hash)
                .map(|img| img.data_url.clone())
                .is_some_and(|url| {
                    app.images.queue_decode(
                        app.bridge.as_ref(),
                        key.clone(),
                        &url,
                        DRAFT_THUMB_MAX_SIDE,
                        false,
                    )
                }),
            ImageDecodeKey::DraftLightbox(hash) => app
                .image_lightbox
                .as_ref()
                .is_some_and(|lb| lb.key == key)
                .then(|| {
                    app.store
                        .input_draft()
                        .images
                        .iter()
                        .find(|img| image_content_hash(&img.data_url) == *hash)
                        .map(|img| img.data_url.clone())
                })
                .flatten()
                .is_some_and(|url| {
                    app.images.queue_decode(
                        app.bridge.as_ref(),
                        key.clone(),
                        &url,
                        LIGHTBOX_IMAGE_MAX_SIDE,
                        false,
                    )
                }),
            ImageDecodeKey::SessionInline { session_id, image_id } => {
                let is_visible = !app.images.intersection_seen
                    || app
                        .images
                        .visible_image_slots
                        .iter()
                        .any(|(s, _, id)| s == session_id && id == image_id);
                active_sid.as_deref() == Some(session_id.as_str())
                    && is_visible
                    && app.images.session_pixels.contains_key(&(session_id.clone(), image_id.clone()))
                    && app.images.queue_session_decode(
                        app.bridge.as_ref(),
                        key.clone(),
                        session_id.clone(),
                        image_id.clone(),
                        INLINE_IMAGE_MAX_SIDE,
                        false,
                    )
            }
            ImageDecodeKey::SessionLightbox { session_id, image_id } => {
                app.image_lightbox.as_ref().is_some_and(|lb| lb.key == key)
                    && app.images.queue_session_decode(
                        app.bridge.as_ref(),
                        key.clone(),
                        session_id.clone(),
                        image_id.clone(),
                        LIGHTBOX_IMAGE_MAX_SIDE,
                        false,
                    )
            }
        };
        if !queued && !app.images.pending_decode_keys.contains(&key) {
            app.images.evict_key(&key, &mut app.composer, &mut app.image_lightbox);
        }
    }
}

fn collect_demanded_session_images(app: &DesktopApp, sid: &str) -> Vec<String> {
    let Some(session) = app.store.backend.sync.session.as_ref() else {
        return Vec::new();
    };
    if !app.images.intersection_seen && !app.store.timeline_summary().has_message_images {
        return Vec::new();
    }
    let visible_ids: Option<BTreeSet<&str>> = app.images.intersection_seen.then(|| {
        app.images
            .visible_image_slots
            .iter()
            .filter(|(s, _, _)| s == sid)
            .map(|(_, _, img_id)| img_id.as_str())
            .collect()
    });
    if visible_ids.as_ref().is_some_and(BTreeSet::is_empty) {
        return Vec::new();
    }
    let cap = if visible_ids.is_some() {
        MAX_SESSION_IMAGE_PIXELS
    } else {
        INITIAL_SESSION_IMAGE_PREFETCH
    };
    let mut seen = BTreeSet::new();
    let mut demanded = Vec::new();
    for turn in session.facts.iter().rev() {
        for item in turn.items.iter().rev() {
            let images: &[protocol::ImageAttachment] = match item {
                HistoryItem::Message { images, .. } => images,
                HistoryItem::Tool { result: Some(res), .. } if visible_ids.is_some() => &res.images,
                _ => &[],
            };
            for img in images.iter().rev() {
                if let Some(vis) = visible_ids.as_ref()
                    && !vis.contains(img.id.as_str())
                {
                    continue;
                }
                if seen.insert(img.id.as_str()) {
                    demanded.push(img.id.clone());
                    if demanded.len() >= cap {
                        return demanded;
                    }
                }
            }
        }
    }
    demanded
}

pub(super) fn ensure_images_loaded(app: &mut DesktopApp) {
    if app.is_window_minimized() {
        app.images_deferred_while_minimized = true;
        return;
    }
    for image in &app.store.input_draft().images {
        let hash = image_content_hash(&image.data_url);
        if app.composer.decoded_images.contains_key(&hash) {
            continue;
        }
        if let Some(px) = app.images.draft_thumbs.get(&hash) {
            app.composer.decoded_images.insert(hash, px.clone());
            continue;
        }
        let decode_key = ImageDecodeKey::DraftThumb(hash);
        app.images.queue_decode(
            app.bridge.as_ref(),
            decode_key,
            &image.data_url,
            DRAFT_THUMB_MAX_SIDE,
            false,
        );
    }

    let active_sid = app.store.backend.sync.session.as_ref().map(|s| s.summary.thread_id.clone());
    if let Some(sid) = active_sid {
        let demanded_ids = collect_demanded_session_images(app, &sid);
        for img_id in &demanded_ids {
            let img_key = (sid.clone(), img_id.clone());
            if app.images.session_pixels.contains_key(&img_key) {
                app.images.session_pixels.touch(&img_key);
            }
        }
        let mut inflight = app
            .images
            .pending_decode_keys
            .iter()
            .filter(|k| matches!(k, ImageDecodeKey::SessionInline { session_id, .. } if session_id == &sid))
            .count();
        for img_id in demanded_ids {
            if inflight >= MAX_INFLIGHT_SESSION_IMAGES {
                break;
            }
            let img_key = (sid.clone(), img_id.clone());
            if app.images.session_pixels.contains_key(&img_key) {
                continue;
            }
            let decode_key = ImageDecodeKey::SessionInline {
                session_id: sid.clone(),
                image_id: img_id.clone(),
            };
            if app.images.queue_session_decode(
                app.bridge.as_ref(),
                decode_key,
                sid.clone(),
                img_id,
                INLINE_IMAGE_MAX_SIDE,
                false,
            ) {
                inflight += 1;
            }
        }
    }

    if let Some(lb) = app.image_lightbox.as_ref()
        && !app.images.lightbox_pixels.contains_key(&lb.key)
    {
        match &lb.key {
            ImageDecodeKey::SessionLightbox { session_id, image_id } => {
                app.images.queue_session_decode(
                    app.bridge.as_ref(),
                    lb.key.clone(),
                    session_id.clone(),
                    image_id.clone(),
                    LIGHTBOX_IMAGE_MAX_SIDE,
                    false,
                );
            }
            ImageDecodeKey::DraftLightbox(hash) => {
                if let Some(url) = app
                    .store
                    .input_draft()
                    .images
                    .iter()
                    .find(|img| image_content_hash(&img.data_url) == *hash)
                    .map(|img| img.data_url.clone())
                {
                    app.images.queue_decode(
                        app.bridge.as_ref(),
                        lb.key.clone(),
                        &url,
                        LIGHTBOX_IMAGE_MAX_SIDE,
                        false,
                    );
                }
            }
            ImageDecodeKey::DraftThumb(_) | ImageDecodeKey::SessionInline { .. } => {}
        }
    }
}

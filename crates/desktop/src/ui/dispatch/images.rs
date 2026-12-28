use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use protocol::HistoryItem;
use rune::Pixels;

use crate::bridge::{Bridge, BridgeEvent, BridgeQueue, ImageDecodeKey};

use super::{DesktopApp, ImageLightboxState};
use crate::state::drafts::Draft;

pub(super) const MAX_SESSION_IMAGE_PIXELS: usize = 32;
pub(super) const MAX_SESSION_IMAGE_BYTES: usize = 24 * 1024 * 1024;
const INITIAL_SESSION_IMAGE_PREFETCH: usize = 8;
const MAX_INFLIGHT_SESSION_IMAGES: usize = 6;
const MAX_DRAFT_THUMB_PIXELS: usize = 24;
const MAX_DRAFT_THUMB_BYTES: usize = 4 * 1024 * 1024;

fn rgba_bytes(width: u32, height: u32) -> usize {
    (width as usize).saturating_mul(height as usize).saturating_mul(4)
}

#[derive(Debug, Default)]
pub(crate) struct PixelCache<K> {
    entries: BTreeMap<K, Pixels>,
    // Only 24 or 32 entries. Keep accounting next to the eviction order.
    order: Vec<(K, usize)>,
}

impl<K: Ord + Clone> PixelCache<K> {
    pub(crate) fn contains_key(&self, key: &K) -> bool {
        self.entries.contains_key(key)
    }

    fn total_bytes(&self) -> usize {
        self.order.iter().map(|(_, bytes)| *bytes).sum()
    }

    fn touch(&mut self, key: &K) {
        if let Some(pos) = self.order.iter().position(|(k, _)| k == key) {
            self.order[pos..].rotate_left(1);
        }
    }

    fn remove(&mut self, key: &K) {
        if self.entries.remove(key).is_some() {
            self.order.retain(|(k, _)| k != key);
        }
    }

    pub(crate) fn insert_with_budget(
        &mut self,
        key: &K,
        value: Pixels,
        bytes: usize,
        max_entries: usize,
        max_bytes: usize,
        protected: impl Fn(&K) -> bool,
    ) {
        if self.entries.insert(key.clone(), value).is_some() {
            self.order.retain(|(k, _)| k != key);
        }
        self.order.push((key.clone(), bytes));
        self.evict_over_budget(max_entries, max_bytes, |k| k == key || protected(k));
    }

    fn evict_over_budget(&mut self, max_entries: usize, max_bytes: usize, protected: impl Fn(&K) -> bool) {
        let mut bytes = self.total_bytes();
        while self.order.len() > max_entries || bytes > max_bytes {
            let victim = self
                .order
                .iter()
                .position(|(key, _)| !protected(key))
                .or_else(|| (self.order.len() > max_entries).then_some(0));
            let Some(pos) = victim else { break };
            let (oldest, size) = self.order.remove(pos);
            self.entries.remove(&oldest);
            bytes -= size;
        }
    }

    fn retain(&mut self, mut keep: impl FnMut(&K, &Pixels) -> bool) -> bool {
        self.entries.retain(|key, px| keep(key, px));
        if self.entries.len() == self.order.len() {
            return false;
        }
        self.order.retain(|(key, _)| self.entries.contains_key(key));
        true
    }
}

#[derive(Default)]
pub struct ImageCacheUi {
    pub(crate) session_pixels: PixelCache<(String, String)>,
    pub(crate) draft_thumbs: PixelCache<u64>,
    lightbox: Option<(ImageDecodeKey, Pixels)>,
    pub(crate) pending_decode_keys: BTreeSet<ImageDecodeKey>,
    pub(crate) failed_decode_keys: BTreeSet<ImageDecodeKey>,
    pub(crate) visible_image_slots: BTreeSet<(String, String, String)>,
    pub(crate) intersection_seen: bool,
}

impl ImageCacheUi {
    pub fn session_pixels_map(&self) -> &BTreeMap<(String, String), Pixels> {
        &self.session_pixels.entries
    }

    pub fn session_pixels(&self, key: &(String, String)) -> Option<&Pixels> {
        self.session_pixels.entries.get(key)
    }

    pub fn session_pixel_bytes(&self) -> usize {
        self.session_pixels.total_bytes()
    }

    pub fn lightbox_pixels(&self, key: &ImageDecodeKey) -> Option<&Pixels> {
        self.lightbox.as_ref().filter(|(k, _)| k == key).map(|(_, px)| px)
    }

    pub fn clear_lightbox(&mut self) {
        self.lightbox = None;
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
                self.lightbox.take_if(|(k, _)| k == key);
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
        let mut evicted = self.session_pixels.retain(|_, px| !px.needs_reload());
        evicted |= self.draft_thumbs.retain(|hash, px| {
            if px.needs_reload() {
                composer.decoded_images.remove(hash);
                return false;
            }
            true
        });
        if let Some((key, _)) = self.lightbox.take_if(|(_, px)| px.needs_reload()) {
            if let Some(lb) = lightbox.as_mut()
                && lb.key == key
            {
                lb.pixels = None;
            }
            evicted = true;
        }
        evicted
    }

    fn key_needs_reload(&self, key: &ImageDecodeKey) -> bool {
        match key {
            ImageDecodeKey::DraftThumb(hash) => {
                self.draft_thumbs.entries.get(hash).is_some_and(Pixels::needs_reload)
            }
            ImageDecodeKey::SessionInline { session_id, image_id } => self
                .session_pixels
                .entries
                .get(&(session_id.clone(), image_id.clone()))
                .is_some_and(Pixels::needs_reload),
            ImageDecodeKey::DraftLightbox(_) | ImageDecodeKey::SessionLightbox { .. } => {
                self.lightbox_pixels(key).is_some_and(Pixels::needs_reload)
            }
        }
    }

    pub fn clear_session_failures(&mut self, session_id: &str) {
        self.failed_decode_keys.retain(|key| key.session_id() != Some(session_id));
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
        self.lightbox.take_if(|(key, _)| Some(&*key) != active_lightbox);
        self.draft_thumbs.retain(|hash, _| active_draft_hashes.contains(hash));
        let visible = |(s, id): &(String, String)| {
            self.visible_image_slots.iter().any(|(vs, _, vid)| vs == s && vid == id)
        };
        if aggressive {
            self.session_pixels
                .retain(|key, _| active_session.is_none_or(|s| key.0 == s) && visible(key));
        } else {
            self.session_pixels.retain(|(s, _), _| active_session == Some(s.as_str()));
            self.session_pixels.evict_over_budget(
                MAX_SESSION_IMAGE_PIXELS,
                MAX_SESSION_IMAGE_BYTES / 2,
                visible,
            );
        }
    }

    pub fn prune_sessions(&mut self, valid_sessions: &BTreeSet<&str>) {
        self.session_pixels.retain(|(s, _), _| valid_sessions.contains(s.as_str()));
        self.visible_image_slots.retain(|(s, _, _)| valid_sessions.contains(s.as_str()));
        let valid = |key: &ImageDecodeKey| key.session_id().is_none_or(|sid| valid_sessions.contains(sid));
        self.lightbox.take_if(|(key, _)| !valid(key));
        self.failed_decode_keys.retain(valid);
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

    pub(super) fn queue_decode(
        &mut self,
        bridge: Option<&Bridge>,
        key: &ImageDecodeKey,
        draft: &Draft,
    ) -> bool {
        let Some(bridge) = bridge else { return false };
        if self.failed_decode_keys.contains(key) || self.pending_decode_keys.contains(key) {
            return false;
        }
        let upload = match key {
            ImageDecodeKey::DraftThumb(hash) | ImageDecodeKey::DraftLightbox(hash) => {
                let Some(img) = draft.images.iter().find(|image| image.hash() == *hash) else {
                    return false;
                };
                Some(Arc::clone(img.upload()))
            }
            ImageDecodeKey::SessionInline { .. } | ImageDecodeKey::SessionLightbox { .. } => None,
        };
        self.pending_decode_keys.insert(key.clone());
        bridge.decode_image_async(key.clone(), upload);
        true
    }
}

pub(super) fn open_lightbox(
    app: &mut DesktopApp,
    key: ImageDecodeKey,
    name: String,
    dimensions: Option<(u32, u32)>,
    preview: Option<Pixels>,
) {
    app.images.clear_failure(&key);
    let pixels = app.images.lightbox_pixels(&key).cloned().or_else(|| {
        app.images.queue_decode(app.bridge.as_ref(), &key, app.store.input_draft());
        preview
    });
    app.dialog_enter.restart();
    app.image_lightbox = Some(ImageLightboxState { key, name, dimensions, pixels });
}

fn decoded_pixels(
    existing: Option<&Pixels>,
    key: &ImageDecodeKey,
    (width, height, rgba): (u32, u32, Vec<u8>),
    queue: Option<&BridgeQueue>,
) -> Pixels {
    if let Some(px) = existing {
        px.set_gpu_only(width, height, rgba);
        return px.clone();
    }
    let px = Pixels::from_rgba_gpu_only(width, height, rgba);
    if let Some(queue) = queue {
        let (queue, key) = (queue.clone(), key.clone());
        px.on_reload(move |_| queue.push_event(BridgeEvent::ImageReloadRequested(key.clone())));
    }
    px
}

pub(super) fn sync_active_draft_thumbnails(app: &mut DesktopApp) {
    let active_hashes = app.store.input_draft().image_hashes();
    app.composer.decoded_images.retain(|hash, _| active_hashes.contains(hash));
    for hash in active_hashes {
        if !app.composer.decoded_images.contains_key(&hash)
            && let Some(px) = app.images.draft_thumbs.entries.get(&hash)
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
    let active_draft_hashes = app.store.input_draft().image_hashes();
    let bridge_queue = app.bridge.as_ref().map(Bridge::queue);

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
        if let Some(sid) = key.session_id()
            && valid_sessions.as_ref().is_some_and(|valid| !valid.contains(sid))
        {
            continue;
        }
        let bytes = rgba_bytes(w, h);
        let pixels = |existing: Option<&Pixels>| decoded_pixels(existing, &key, (w, h, rgba), bridge_queue);
        match &key {
            ImageDecodeKey::DraftThumb(hash) => {
                let cache = &mut app.images.draft_thumbs;
                cache.insert_with_budget(
                    hash,
                    pixels(cache.entries.get(hash)),
                    bytes,
                    MAX_DRAFT_THUMB_PIXELS,
                    MAX_DRAFT_THUMB_BYTES,
                    |h| active_draft_hashes.contains(h),
                );
            }
            ImageDecodeKey::SessionInline { session_id, image_id } => {
                let map_key = (session_id.clone(), image_id.clone());
                let cache = &mut app.images.session_pixels;
                cache.insert_with_budget(
                    &map_key,
                    pixels(cache.entries.get(&map_key)),
                    bytes,
                    MAX_SESSION_IMAGE_PIXELS,
                    MAX_SESSION_IMAGE_BYTES,
                    |(s, id)| app.images.visible_image_slots.iter().any(|(vs, _, vid)| vs == s && vid == id),
                );
            }
            ImageDecodeKey::DraftLightbox(_) | ImageDecodeKey::SessionLightbox { .. } => {
                if let Some(lb) = app.image_lightbox.as_mut()
                    && lb.key == key
                {
                    let px = pixels(app.images.lightbox_pixels(&key));
                    lb.pixels = Some(px.clone());
                    app.images.lightbox = Some((key, px));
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
    for key in keys {
        if app.images.pending_decode_keys.contains(&key) {
            continue;
        }
        let needed = match &key {
            ImageDecodeKey::DraftThumb(_) => true,
            ImageDecodeKey::DraftLightbox(_) | ImageDecodeKey::SessionLightbox { .. } => {
                app.image_lightbox.as_ref().is_some_and(|lb| lb.key == key)
            }
            ImageDecodeKey::SessionInline { session_id, image_id } => {
                let visible = !app.images.intersection_seen
                    || app
                        .images
                        .visible_image_slots
                        .iter()
                        .any(|(s, _, id)| s == session_id && id == image_id);
                app.store.active_session_id() == Some(session_id.as_str())
                    && visible
                    && app.images.session_pixels.contains_key(&(session_id.clone(), image_id.clone()))
            }
        };
        if !needed || !app.images.queue_decode(app.bridge.as_ref(), &key, app.store.input_draft()) {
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
    let cap = visible_ids
        .as_ref()
        .map_or(INITIAL_SESSION_IMAGE_PREFETCH, |ids| ids.len().min(MAX_SESSION_IMAGE_PIXELS));
    if cap == 0 {
        return Vec::new();
    }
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
    let bridge = app.bridge.as_ref();
    let draft = app.store.input_draft();
    for image in &draft.images {
        let hash = image.hash();
        if app.composer.decoded_images.contains_key(&hash) {
            continue;
        }
        if let Some(px) = app.images.draft_thumbs.entries.get(&hash) {
            app.composer.decoded_images.insert(hash, px.clone());
        } else {
            app.images.queue_decode(bridge, &ImageDecodeKey::DraftThumb(hash), draft);
        }
    }

    if let Some(session) = &app.store.backend.sync.session {
        let sid = &session.summary.thread_id;
        let mut inflight = app
            .images
            .pending_decode_keys
            .iter()
            .filter(|k| matches!(k, ImageDecodeKey::SessionInline { session_id, .. } if session_id == sid))
            .count();
        for image_id in collect_demanded_session_images(app, sid) {
            let key = (sid.clone(), image_id);
            if app.images.session_pixels.contains_key(&key) {
                app.images.session_pixels.touch(&key);
            } else if inflight < MAX_INFLIGHT_SESSION_IMAGES {
                let key = ImageDecodeKey::SessionInline { session_id: key.0, image_id: key.1 };
                if app.images.queue_decode(bridge, &key, draft) {
                    inflight += 1;
                }
            }
        }
    }

    if let Some(lb) = app.image_lightbox.as_ref()
        && app.images.lightbox_pixels(&lb.key).is_none()
    {
        app.images.queue_decode(bridge, &lb.key, draft);
    }
}

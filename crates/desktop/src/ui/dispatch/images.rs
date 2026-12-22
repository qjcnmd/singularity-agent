use std::collections::{BTreeMap, BTreeSet};

use protocol::HistoryItem;
use rune::Pixels;

use crate::bridge::{Bridge, ImageDecodeKey};

use super::{DesktopApp, image_content_hash};

pub(super) const MAX_SESSION_IMAGE_PIXELS: usize = 32;
const INITIAL_SESSION_IMAGE_PREFETCH: usize = 8;
const MAX_INFLIGHT_SESSION_IMAGES: usize = 6;
const MAX_DRAFT_THUMB_PIXELS: usize = 24;
const MAX_LIGHTBOX_PIXELS: usize = 8;

#[derive(Debug)]
pub(crate) struct LruMap<K, V> {
    entries: BTreeMap<K, V>,
    order: Vec<K>,
}

impl<K, V> Default for LruMap<K, V> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            order: Vec::new(),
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

    pub(crate) fn touch(&mut self, key: &K) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            let entry = self.order.remove(pos);
            self.order.push(entry);
        }
    }

    pub(crate) fn insert(&mut self, key: K, value: V, max: usize) {
        if let Some(pos) = self.order.iter().position(|k| k == &key) {
            self.order.remove(pos);
        } else if self.order.len() >= max {
            let oldest = self.order.remove(0);
            self.entries.remove(&oldest);
        }
        self.order.push(key.clone());
        self.entries.insert(key, value);
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        self.entries.retain(|k, _| keep(k));
        self.order.retain(|k| self.entries.contains_key(k));
    }
}

/// UI-owned decoded image pixel caches, viewport visibility tracking, and decode deduplication.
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

    pub fn lightbox_pixels(&self, key: &ImageDecodeKey) -> Option<&Pixels> {
        self.lightbox_pixels.get(key)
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
        data_url: String,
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
            bridge.decode_data_url_image_async(key, data_url, max_side);
            return true;
        }
        false
    }
}

pub(super) fn sync_active_draft_thumbnails(app: &mut DesktopApp) {
    let active_urls: Vec<String> =
        app.store.input_draft().images.iter().map(|i| i.data_url.clone()).collect();
    app.composer.decoded_images.retain(|url, _| active_urls.iter().any(|u| u == url));
    for url in active_urls {
        if !app.composer.decoded_images.contains_key(&url) {
            let hash = image_content_hash(&url);
            if let Some(px) = app.images.draft_thumbs.get(&hash).cloned() {
                app.composer.decoded_images.insert(url, px);
            }
        }
    }
}

pub(super) fn sync_decoded_images(app: &mut DesktopApp) {
    let valid_sessions_for_decode: Option<BTreeSet<String>> = app
        .store
        .sync
        .bootstrap
        .as_ref()
        .map(|b| b.sessions_by_workspace.values().flatten().map(|s| s.thread_id.clone()).collect());
    for (key, result) in std::mem::take(&mut app.store.decoded_image_queue) {
        app.images.pending_decode_keys.remove(&key);
        let (w, h, rgba) = match result {
            Ok(decoded) => {
                app.images.failed_decode_keys.remove(&key);
                decoded
            }
            Err(_) => {
                app.images.failed_decode_keys.insert(key);
                continue;
            }
        };
        let px = Pixels::from_rgba(w, h, rgba);
        match key {
            ImageDecodeKey::DraftThumb(hash) => {
                app.images.draft_thumbs.insert(hash, px, MAX_DRAFT_THUMB_PIXELS);
            }
            ImageDecodeKey::SessionInline { session_id, image_id } => {
                if valid_sessions_for_decode.as_ref().is_some_and(|valid| !valid.contains(&session_id)) {
                    continue;
                }
                app.images.session_pixels.insert((session_id, image_id), px, MAX_SESSION_IMAGE_PIXELS);
            }
            ImageDecodeKey::DraftLightbox(_) | ImageDecodeKey::SessionLightbox { .. } => {
                if let ImageDecodeKey::SessionLightbox { ref session_id, .. } = key
                    && valid_sessions_for_decode.as_ref().is_some_and(|valid| !valid.contains(session_id))
                {
                    continue;
                }
                if app.image_lightbox.as_ref().is_some_and(|lb| lb.key == key)
                    && let Some(lb) = app.image_lightbox.as_mut()
                {
                    lb.pixels = Some(px.clone());
                }
                app.images.lightbox_pixels.insert(key, px, MAX_LIGHTBOX_PIXELS);
            }
        }
    }
    sync_active_draft_thumbnails(app);
}

fn collect_demanded_session_images(app: &DesktopApp, sid: &str) -> Vec<String> {
    let Some(session) = app.store.sync.session.as_ref() else {
        return Vec::new();
    };
    let visible_ids: Option<BTreeSet<&str>> = app.images.intersection_seen.then(|| {
        app.images
            .visible_image_slots
            .iter()
            .filter(|(s, _, _)| s == sid)
            .map(|(_, _, img_id)| img_id.as_str())
            .collect()
    });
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
    // Decode draft image thumbnails off the UI thread (keyed by compact content hash).
    let draft_images: Vec<String> =
        app.store.input_draft().images.iter().map(|i| i.data_url.clone()).collect();
    for data_url in draft_images {
        let hash = image_content_hash(&data_url);
        if let Some(px) = app.images.draft_thumbs.get(&hash).cloned() {
            app.composer.decoded_images.entry(data_url).or_insert(px);
            continue;
        }
        let decode_key = ImageDecodeKey::DraftThumb(hash);
        app.images.queue_decode(app.bridge.as_ref(), decode_key, data_url, 256, false);
    }

    // Fetch & decode only demanded (visible or initial bounded prefetch) images in the active session.
    let active_sid = app.store.sync.session.as_ref().map(|s| s.summary.thread_id.clone());
    if let Some(sid) = active_sid {
        let demanded_ids = collect_demanded_session_images(app, &sid);
        // Protect currently demanded cached entries from eviction by touching them first.
        for img_id in &demanded_ids {
            let img_key = (sid.clone(), img_id.clone());
            if app.images.session_pixels.contains_key(&img_key) {
                app.images.session_pixels.touch(&img_key);
            }
            if app.store.session_images.contains_key(&img_key) {
                app.store.touch_session_image(&sid, img_id);
            }
        }
        let mut inflight = app.store.pending_session_image_reads.iter().filter(|(s, _)| s == &sid).count()
            + app
                .images
                .pending_decode_keys
                .iter()
                .filter(
                    |k| matches!(k, ImageDecodeKey::SessionInline { session_id, .. } if session_id == &sid),
                )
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
            if let Some(data_url) = app.store.session_images.get(&img_key).cloned() {
                if app.images.queue_decode(app.bridge.as_ref(), decode_key, data_url, 1024, false) {
                    inflight += 1;
                }
            } else if !app.images.failed_decode_keys.contains(&decode_key)
                && !app.store.failed_session_images.contains(&img_key)
                && let Some(bridge) = app.bridge.as_ref()
                && app.store.pending_session_image_reads.insert(img_key)
            {
                inflight += 1;
                bridge.session_image_read(sid.clone(), img_id);
            }
        }
    }

    // If an open session-image lightbox just received its data_url, trigger crisp 1600px decode.
    if let Some(lb) = app.image_lightbox.as_ref()
        && let ImageDecodeKey::SessionLightbox { ref session_id, ref image_id } = lb.key
        && !app.images.lightbox_pixels.contains_key(&lb.key)
        && let Some(data_url) = app.store.session_images.get(&(session_id.clone(), image_id.clone())).cloned()
    {
        app.images.queue_decode(app.bridge.as_ref(), lb.key.clone(), data_url, 1600, false);
    }
}

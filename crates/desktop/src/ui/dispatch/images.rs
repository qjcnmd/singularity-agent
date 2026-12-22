use std::collections::{BTreeMap, BTreeSet};

use protocol::HistoryItem;
use rune::Pixels;

use crate::bridge::ImageDecodeKey;
use crate::state::execution::SessionContext;

use super::{DesktopApp, image_content_hash};

pub(super) const MAX_SESSION_IMAGE_PIXELS: usize = 32;
const INITIAL_SESSION_IMAGE_PREFETCH: usize = 8;
const MAX_INFLIGHT_SESSION_IMAGES: usize = 6;
const MAX_DRAFT_THUMB_PIXELS: usize = 24;
const MAX_LIGHTBOX_PIXELS: usize = 8;

fn touch_lru<K: Eq>(order: &mut Vec<K>, key: &K) {
    if let Some(pos) = order.iter().position(|k| k == key) {
        let entry = order.remove(pos);
        order.push(entry);
    }
}

fn insert_lru<K: Ord + Clone, V>(map: &mut BTreeMap<K, V>, order: &mut Vec<K>, key: K, value: V, max: usize) {
    if let Some(pos) = order.iter().position(|k| k == &key) {
        order.remove(pos);
    } else if order.len() >= max {
        let oldest = order.remove(0);
        map.remove(&oldest);
    }
    order.push(key.clone());
    map.insert(key, value);
}

pub(super) fn sync_active_draft_thumbnails(app: &mut DesktopApp) {
    let active_urls: Vec<String> =
        app.store.input_draft().images.iter().map(|i| i.data_url.clone()).collect();
    app.composer.decoded_images.retain(|url, _| active_urls.iter().any(|u| u == url));
    for url in active_urls {
        if !app.composer.decoded_images.contains_key(&url) {
            let hash = image_content_hash(&url);
            if let Some(px) = app.draft_thumb_pixels.get(&hash).cloned() {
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
        app.pending_decode_keys.remove(&key);
        let (w, h, rgba) = match result {
            Ok(decoded) => {
                app.failed_decode_keys.remove(&key);
                decoded
            }
            Err(_) => {
                app.failed_decode_keys.insert(key);
                continue;
            }
        };
        let px = Pixels::from_rgba(w, h, rgba);
        match key {
            ImageDecodeKey::DraftThumb(hash) => {
                insert_lru(
                    &mut app.draft_thumb_pixels,
                    &mut app.draft_thumb_pixels_order,
                    hash,
                    px,
                    MAX_DRAFT_THUMB_PIXELS,
                );
            }
            ImageDecodeKey::SessionInline { session_id, image_id } => {
                if valid_sessions_for_decode.as_ref().is_some_and(|valid| !valid.contains(&session_id)) {
                    continue;
                }
                insert_lru(
                    &mut app.session_images_pixels,
                    &mut app.session_images_pixels_order,
                    (session_id, image_id),
                    px,
                    MAX_SESSION_IMAGE_PIXELS,
                );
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
                insert_lru(
                    &mut app.lightbox_pixels,
                    &mut app.lightbox_pixels_order,
                    key,
                    px,
                    MAX_LIGHTBOX_PIXELS,
                );
            }
        }
    }
    sync_active_draft_thumbnails(app);
}

fn collect_demanded_session_images(app: &DesktopApp, sid: &str) -> Vec<String> {
    let Some(session) = app.store.sync.session.as_ref() else {
        return Vec::new();
    };
    let visible_ids: Option<BTreeSet<&str>> = app.session_image_intersection_seen.then(|| {
        app.visible_image_slots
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

pub(super) fn ensure_images_and_session_context_loaded(app: &mut DesktopApp) {
    // Decode draft image thumbnails off the UI thread (keyed by compact content hash).
    let draft_images: Vec<String> =
        app.store.input_draft().images.iter().map(|i| i.data_url.clone()).collect();
    for data_url in draft_images {
        let hash = image_content_hash(&data_url);
        if let Some(px) = app.draft_thumb_pixels.get(&hash).cloned() {
            app.composer.decoded_images.entry(data_url).or_insert(px);
            continue;
        }
        let decode_key = ImageDecodeKey::DraftThumb(hash);
        if !app.failed_decode_keys.contains(&decode_key)
            && app.pending_decode_keys.insert(decode_key.clone())
            && let Some(bridge) = app.bridge.as_ref()
        {
            bridge.decode_data_url_image_async(decode_key, data_url, 256);
        }
    }

    // Fetch & decode only demanded (visible or initial bounded prefetch) images in the active session.
    let active_sid = app.store.sync.session.as_ref().map(|s| s.summary.thread_id.clone());
    if let Some(sid) = active_sid {
        let demanded_ids = collect_demanded_session_images(app, &sid);
        // Protect currently demanded cached entries from eviction by touching them first.
        for img_id in &demanded_ids {
            let img_key = (sid.clone(), img_id.clone());
            if app.session_images_pixels.contains_key(&img_key) {
                touch_lru(&mut app.session_images_pixels_order, &img_key);
            }
            if app.store.session_images.contains_key(&img_key) {
                app.store.touch_session_image(&sid, img_id);
            }
        }
        let mut inflight = app.store.pending_session_image_reads.iter().filter(|(s, _)| s == &sid).count()
            + app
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
            if app.session_images_pixels.contains_key(&img_key) {
                continue;
            }
            let decode_key = ImageDecodeKey::SessionInline {
                session_id: sid.clone(),
                image_id: img_id.clone(),
            };
            if app.failed_decode_keys.contains(&decode_key) {
                continue;
            }
            if let Some(data_url) = app.store.session_images.get(&img_key).cloned() {
                if app.pending_decode_keys.insert(decode_key.clone())
                    && let Some(bridge) = app.bridge.as_ref()
                {
                    inflight += 1;
                    bridge.decode_data_url_image_async(decode_key, data_url, 1024);
                }
            } else if !app.store.failed_session_images.contains(&img_key)
                && app.store.pending_session_image_reads.insert(img_key)
                && let Some(bridge) = app.bridge.as_ref()
            {
                inflight += 1;
                bridge.session_image_read(sid.clone(), img_id);
            }
        }
        if let Some(session) = app.store.sync.session.as_mut()
            && app.store.prefs.background_open
            && app.right_rail.context_open
            && session.runtime.phase == protocol::SessionPhase::Idle
            && session.context == SessionContext::Missing
            && let Some(bridge) = app.bridge.as_ref()
        {
            let request_id = bridge.next_request_id();
            session.context = SessionContext::Loading(request_id);
            bridge.inspect_session_context(sid, request_id);
        }
    }

    // If an open session-image lightbox just received its data_url, trigger crisp 1600px decode.
    if let Some(lb) = app.image_lightbox.as_ref()
        && let ImageDecodeKey::SessionLightbox { ref session_id, ref image_id } = lb.key
        && !app.lightbox_pixels.contains_key(&lb.key)
        && !app.failed_decode_keys.contains(&lb.key)
        && let Some(data_url) = app.store.session_images.get(&(session_id.clone(), image_id.clone())).cloned()
        && app.pending_decode_keys.insert(lb.key.clone())
        && let Some(bridge) = app.bridge.as_ref()
    {
        bridge.decode_data_url_image_async(lb.key.clone(), data_url, 1600);
    }
}

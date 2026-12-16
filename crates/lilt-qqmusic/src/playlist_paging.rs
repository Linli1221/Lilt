use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{Map, Value};
use tokio::sync::oneshot;

use crate::error::QqError;
use crate::models::{obj, parse_number};

pub const PLAYLIST_PAGE_SIZE: usize = 100;

#[derive(Debug, Clone)]
pub struct PlaylistPage<T> {
    pub items: Vec<T>,
    pub raw_count: usize,
    pub total: i64,
    pub more: bool,
    pub has_more_present: bool,
}

impl<T> Default for PlaylistPage<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            raw_count: 0,
            total: 0,
            more: false,
            has_more_present: false,
        }
    }
}

pub fn decode_liked_songs_page(data: &Map<String, Value>) -> Result<PlaylistPage<i64>, QqError> {
    for key in ["code", "subcode"] {
        if let Some(raw) = data.get(key) {
            if raw != 0 {
                return Err(QqError::Message(format!("qqmusic: liked songs code {raw}")));
            }
        }
    }
    let total = parse_number(data.get("total_song_num")).unwrap_or(0);
    let more_val = data.get("hasmore");
    let more = parse_number(more_val).unwrap_or(0) == 1
        || more_val.and_then(|v| v.as_bool()).unwrap_or(false);

    let songs_arr = data
        .get("songlist")
        .and_then(|v| v.as_array())
        .map(|v| v.as_slice())
        .unwrap_or(&[]);

    let mut items = Vec::with_capacity(songs_arr.len());
    for entry in songs_arr {
        if let Some(m) = entry.as_object() {
            if let Some(id) = liked_song_track_id(m) {
                items.push(id);
            }
        }
    }
    Ok(PlaylistPage {
        items,
        raw_count: songs_arr.len(),
        total,
        more,
        has_more_present: more_val.is_some(),
    })
}

fn liked_song_track_id(mut m: &Map<String, Value>) -> Option<i64> {
    if let Some(nested) = obj(m.get("musicData")) {
        m = nested;
    }
    if let Some(nested) = obj(m.get("songInfo")) {
        m = nested;
    }
    if let Some(nested) = obj(m.get("track_info")) {
        m = nested;
    }
    let has_mid = ["mid", "songmid", "songMid"]
        .iter()
        .any(|k| matches!(m.get(*k), Some(Value::String(s)) if !s.is_empty()));
    if !has_mid {
        return None;
    }
    let id = ["id", "songid", "songId"]
        .iter()
        .find_map(|k| parse_number(m.get(*k)))
        .unwrap_or(0);
    (id > 0).then_some(id)
}

pub type PageFetchFn<T> = Arc<
    dyn Fn(usize) -> Pin<Box<dyn Future<Output = Result<PlaylistPage<T>, QqError>> + Send>>
        + Send
        + Sync,
>;

/// Fetches fixed-offset pages after page zero using up to 4 concurrent workers.
/// Cancels in-flight later pages as soon as an earlier page errors, is short, or `!more`.
pub async fn prefetch_playlist_pages<T: Send + 'static>(
    pages: usize,
    fetch: PageFetchFn<T>,
) -> Vec<Result<PlaylistPage<T>, QqError>> {
    if pages == 0 {
        return Vec::new();
    }
    struct State<T> {
        next_page: usize,
        stop_page: usize,
        results: Vec<Option<Result<PlaylistPage<T>, QqError>>>,
        in_flight: std::collections::HashMap<usize, oneshot::Sender<()>>,
    }

    let mut results = Vec::with_capacity(pages);
    for _ in 0..pages {
        results.push(None);
    }
    let state = Arc::new(Mutex::new(State {
        next_page: 0,
        stop_page: pages,
        results,
        in_flight: std::collections::HashMap::new(),
    }));

    let workers = pages.min(4);
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let state = Arc::clone(&state);
        let fetch = Arc::clone(&fetch);
        handles.push(tokio::spawn(async move {
            loop {
                let (idx, cancel_rx) = {
                    let mut st = state.lock();
                    if st.next_page >= st.stop_page {
                        return;
                    }
                    let idx = st.next_page;
                    st.next_page += 1;
                    let (tx, rx) = oneshot::channel();
                    st.in_flight.insert(idx, tx);
                    (idx, rx)
                };

                let begin = (idx + 1) * PLAYLIST_PAGE_SIZE;
                let res = tokio::select! {
                    biased;
                    _ = cancel_rx => Err(QqError::Cancelled),
                    r = fetch(begin) => r,
                };

                let stop = match &res {
                    Err(_) => true,
                    Ok(p) => p.raw_count < PLAYLIST_PAGE_SIZE || !p.more,
                };

                let mut st = state.lock();
                st.in_flight.remove(&idx);
                st.results[idx] = Some(res);
                if stop && idx + 1 < st.stop_page {
                    st.stop_page = idx + 1;
                    let to_cancel: Vec<usize> = st
                        .in_flight
                        .keys()
                        .copied()
                        .filter(|&k| k > idx)
                        .collect();
                    for k in to_cancel {
                        if let Some(tx) = st.in_flight.remove(&k) {
                            let _ = tx.send(());
                        }
                    }
                }
            }
        }));
    }

    for h in handles {
        let _ = h.await;
    }

    let mut st = state.lock();
    let stop = st.stop_page;
    st.results
        .drain(..stop)
        .map(|opt| opt.unwrap_or_else(|| Err(QqError::Cancelled)))
        .collect()
}

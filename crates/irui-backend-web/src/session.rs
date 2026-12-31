//! Multi-session LiveView isolation, outbound coalescing queue (`P10`), and
//! string-table interning helper for compact patches (`P12`). Pure `no_std`.

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::Patch;
use irui_core::geom::Rect;

const MAX_DAMAGE_RECTS: usize = 64;
/// Maximum combined upserts and removals retained in a session's pending patch.
pub const MAX_PENDING_CHANGES: usize = 1024;

/// An outbound patch rejected without changing the session's pending patch.
#[derive(Debug, PartialEq)]
pub enum EnqueueError {
    /// Flush the pending patch before retrying this patch.
    FlushRequired(Patch),
    /// This patch alone exceeds the change budget. Split it or resynchronize.
    PatchTooLarge(Patch),
}

fn change_count(patch: &Patch) -> usize {
    patch.upserts.len().saturating_add(patch.removes.len())
}

fn append_damage(damage: &mut Vec<Rect>, incoming: Vec<Rect>) {
    if damage.len().saturating_add(incoming.len()) <= MAX_DAMAGE_RECTS {
        damage.extend(incoming);
    } else {
        let mut rects = damage.drain(..).chain(incoming).filter(|r| !r.is_empty());
        let bounds = rects.next().map(|first| {
            let (mut left, mut top, mut right, mut bottom) =
                (first.x, first.y, first.right(), first.bottom());
            for r in rects {
                left = left.min(r.x);
                top = top.min(r.y);
                right = right.max(r.right());
                bottom = bottom.max(r.bottom());
            }
            // A rounded-down extent may reconstruct an edge inside the damage.
            let extent = |start, end| {
                let size: f32 = end - start;
                if size == 0.0 || start + size < end {
                    size.next_up()
                } else {
                    size
                }
            };
            Rect::new(left, top, extent(left, right), extent(top, bottom))
        });
        damage.push(bounds.unwrap_or(Rect::EMPTY));
    }
}

/// Per-session state container with bounded outbound queue and auth token.
#[derive(Clone, Debug)]
pub struct SessionEntry {
    /// Session identifier.
    pub id: String,
    /// Required session bearer token (empty disables check for local demos).
    pub auth_token: String,
    /// Latest coalesced outbound patch waiting to be flushed.
    pending_patch: Option<Patch>,
    /// Number of patches dropped/coalesced before flush.
    pub coalesced_count: u64,
    /// Next sequence number to assign.
    pub next_seq: u64,
}

impl SessionEntry {
    /// Create a new session entry.
    pub fn new(id: impl Into<String>, auth_token: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            auth_token: auth_token.into(),
            pending_patch: None,
            coalesced_count: 0,
            next_seq: 1,
        }
    }

    /// Constant-time token comparison without early return on length mismatch.
    pub fn authorize(&self, presented: &str) -> bool {
        if self.auth_token.is_empty() {
            return true;
        }
        let a = self.auth_token.as_bytes();
        let b = presented.as_bytes();
        let mut diff = (a.len() ^ b.len()) as u8;
        let max_len = a.len().max(b.len());
        for i in 0..max_len {
            let x = a.get(i).copied().unwrap_or(0);
            let y = b.get(i).copied().unwrap_or(0);
            diff |= x ^ y;
        }
        diff == 0 && a.len() == b.len()
    }

    /// Enqueue an outbound patch, coalescing with any unsent patch to enforce
    /// backpressure on slow clients.
    ///
    /// Before merging, conservatively budget the combined change counts.
    /// Either error returns the original patch and leaves the queue untouched.
    pub fn enqueue_patch(&mut self, mut patch: Patch) -> Result<(), EnqueueError> {
        let incoming = change_count(&patch);
        if incoming > MAX_PENDING_CHANGES {
            return Err(EnqueueError::PatchTooLarge(patch));
        }
        if self
            .pending_patch
            .as_ref()
            .is_some_and(|pending| change_count(pending) > MAX_PENDING_CHANGES - incoming)
        {
            return Err(EnqueueError::FlushRequired(patch));
        }
        if let Some(prev) = self.pending_patch.take() {
            self.coalesced_count += 1;
            let mut merged = prev;
            merged.seq = patch.seq;
            if patch.viewport.is_some() {
                merged.viewport = patch.viewport;
            }
            append_damage(&mut merged.damage, patch.damage);
            for r in patch.removes {
                if !merged.removes.contains(&r) {
                    merged.removes.push(r);
                }
                merged.upserts.retain(|u| u.id != r);
            }
            for u in patch.upserts {
                merged.removes.retain(|&r| r != u.id);
                if let Some(slot) = merged.upserts.iter_mut().find(|x| x.id == u.id) {
                    *slot = u;
                } else {
                    merged.upserts.push(u);
                }
            }
            self.pending_patch = Some(merged);
        } else {
            if patch.damage.len() > MAX_DAMAGE_RECTS {
                let incoming = core::mem::take(&mut patch.damage);
                append_damage(&mut patch.damage, incoming);
            }
            self.pending_patch = Some(patch);
        }
        Ok(())
    }

    /// Take the coalesced outbound patch ready for transport. Explicit sequence
    /// numbers are preserved; automatic numbering resumes after the emitted value.
    pub fn take_pending(&mut self) -> Option<Patch> {
        let mut patch = self.pending_patch.take()?;
        let seq = *patch.seq.get_or_insert(self.next_seq);
        self.next_seq = seq.wrapping_add(1);
        Some(patch)
    }
}

/// Multi-session registry enforcing per-session isolation and a hard cap.
#[derive(Clone, Debug, Default)]
pub struct SessionStore {
    sessions: BTreeMap<String, SessionEntry>,
    max_sessions: usize,
}

impl SessionStore {
    /// Queue a shared scene change for every connected client. Owners must
    /// resynchronize clients returned here; their existing queue stays intact.
    pub fn broadcast(&mut self, patch: &Patch) -> Vec<(String, EnqueueError)> {
        self.sessions
            .iter_mut()
            .filter_map(|(id, session)| {
                session
                    .enqueue_patch(patch.clone())
                    .err()
                    .map(|error| (id.clone(), error))
            })
            .collect()
    }

    /// Create a store capped at `max_sessions` concurrent sessions.
    pub fn new(max_sessions: usize) -> Self {
        Self {
            sessions: BTreeMap::new(),
            max_sessions: max_sessions.max(1),
        }
    }

    /// Insert a new session. Returns `false` if at capacity or already exists.
    pub fn create(&mut self, id: impl Into<String>, auth_token: impl Into<String>) -> bool {
        let key = id.into();
        if self.sessions.len() >= self.max_sessions || self.sessions.contains_key(&key) {
            return false;
        }
        self.sessions
            .insert(key.clone(), SessionEntry::new(key, auth_token));
        true
    }

    /// Look up a mutable session only if `token` authorizes access.
    pub fn get_authorized(&mut self, id: &str, token: &str) -> Option<&mut SessionEntry> {
        let entry = self.sessions.get_mut(id)?;
        entry.authorize(token).then_some(entry)
    }

    /// Remove a session on disconnect.
    pub fn remove(&mut self, id: &str) -> bool {
        self.sessions.remove(id).is_some()
    }

    /// Number of active sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// True when no sessions are active.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}

/// Bidirectional string-interning dictionary for compact delta patches (`P12`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StringDictionary {
    strings: Vec<String>,
}

impl StringDictionary {
    /// Create an empty dictionary.
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern `s` and return its compact integer symbol ID.
    pub fn intern(&mut self, s: &str) -> u32 {
        if let Some(idx) = self.strings.iter().position(|x| x == s) {
            return idx as u32;
        }
        let id = self.strings.len() as u32;
        self.strings.push(s.to_string());
        id
    }

    /// Resolve a symbol ID back to its string slice.
    pub fn resolve(&self, id: u32) -> Option<&str> {
        self.strings.get(id as usize).map(String::as_str)
    }

    /// Number of unique interned strings.
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    /// True when empty.
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::snap;
    use alloc::vec;
    use irui_core::tree::Kind;

    #[test]
    fn session_store_isolates_auth_and_enforces_cap() {
        let mut store = SessionStore::new(2);
        assert!(store.create("s1", "tok-1"));
        assert!(store.create("s2", "tok-2"));
        assert!(!store.create("s3", "tok-3"));
        assert_eq!(store.len(), 2);

        assert!(store.get_authorized("s1", "wrong").is_none());
        let s1 = store.get_authorized("s1", "tok-1").unwrap();
        s1.enqueue_patch(Patch {
            seq: None,
            viewport: Some((100.0, 50.0)),
            damage: vec![],
            removes: vec![],
            upserts: vec![snap(1, None, Kind::Label, "a", (0.0, 0.0, 20.0, 10.0))],
        })
        .unwrap();
        s1.enqueue_patch(Patch {
            seq: None,
            viewport: None,
            damage: vec![],
            removes: vec![],
            upserts: vec![snap(1, None, Kind::Label, "b", (0.0, 0.0, 20.0, 10.0))],
        })
        .unwrap();
        assert_eq!(s1.coalesced_count, 1);
        let merged = s1.take_pending().unwrap();
        assert_eq!(merged.seq, Some(1));
        let mut next = merged.clone();
        next.seq = None;
        s1.enqueue_patch(next).unwrap();
        assert_eq!(s1.take_pending().unwrap().seq, Some(2));
        assert_eq!(merged.upserts.len(), 1);
        assert_eq!(merged.upserts[0].text, "b");
        assert!(store.remove("s1"));
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn coalesced_damage_stays_bounded_and_covers_every_patch() {
        let mut session = SessionEntry::new("s1", "");
        let mut expected = Rect::EMPTY;
        for i in 0..(MAX_DAMAGE_RECTS * 5) {
            let rect = Rect::new((i % 100) as f32, (i / 100) as f32, 1.0, 1.0);
            expected = expected.union(rect);
            session
                .enqueue_patch(Patch {
                    seq: None,
                    viewport: None,
                    damage: vec![rect],
                    removes: vec![],
                    upserts: vec![],
                })
                .unwrap();
            assert!(session.pending_patch.as_ref().unwrap().damage.len() <= MAX_DAMAGE_RECTS);
        }
        let patch = session.take_pending().unwrap();
        assert_eq!(
            patch
                .damage
                .into_iter()
                .fold(Rect::EMPTY, |a, b| a.union(b)),
            expected
        );
    }

    #[test]
    fn damage_collapse_rounds_both_far_edges_outward() {
        let first = Rect::new(-1000.0, -2000.0, 1000.0, 2000.0);
        let last = Rect::new(0.0, 0.0, 1.00001, 1.00001);
        let mut damage = vec![first; MAX_DAMAGE_RECTS];
        append_damage(&mut damage, vec![last]);
        assert_eq!(damage.len(), 1);
        let bound = damage[0];
        assert!(bound.x <= first.x && bound.y <= first.y);
        assert!(bound.right() >= last.right() && bound.bottom() >= last.bottom());
    }

    #[test]
    fn slow_session_requires_a_flush_without_losing_removals() {
        let mut session = SessionEntry::new("s1", "");
        let empty = || Patch {
            seq: None,
            viewport: None,
            damage: vec![],
            removes: vec![],
            upserts: vec![],
        };
        for id in 0..(MAX_PENDING_CHANGES as u64 - 1) {
            let mut upsert = empty();
            upsert.upserts.push(snap(
                id,
                None,
                Kind::Label,
                "transient",
                (0.0, 0.0, 1.0, 1.0),
            ));
            session.enqueue_patch(upsert).unwrap();
            let mut remove = empty();
            remove.removes.push(id);
            session.enqueue_patch(remove).unwrap();
        }
        let mut last = empty();
        last.removes.push(MAX_PENDING_CHANGES as u64 - 1);
        session.enqueue_patch(last).unwrap();

        let mut overflow = empty();
        overflow.removes.push(MAX_PENDING_CHANGES as u64);
        let Err(EnqueueError::FlushRequired(retry)) = session.enqueue_patch(overflow.clone())
        else {
            panic!("expected an unchanged patch back for retry");
        };
        assert_eq!(retry, overflow);
        let first = session.take_pending().unwrap();
        assert_eq!(first.seq, Some(1));
        assert_eq!(
            first.removes,
            (0..MAX_PENDING_CHANGES as u64).collect::<Vec<_>>()
        );
        assert!(first.upserts.is_empty());
        session.enqueue_patch(retry).unwrap();
        let second = session.take_pending().unwrap();
        assert_eq!(second.seq, Some(2));
        assert_eq!(second.removes, overflow.removes);

        let mut oversized = empty();
        oversized.removes.extend(0..=MAX_PENDING_CHANGES as u64);
        assert_eq!(
            session.enqueue_patch(oversized.clone()),
            Err(EnqueueError::PatchTooLarge(oversized))
        );
        assert!(session.take_pending().is_none());
    }

    #[test]
    fn string_dictionary_deduplicates_repeated_strings() {
        let mut dict = StringDictionary::new();
        let a = dict.intern("Save");
        let b = dict.intern("Cancel");
        let a2 = dict.intern("Save");
        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert_eq!(dict.len(), 2);
        assert_eq!(dict.resolve(b), Some("Cancel"));
        assert_eq!(dict.resolve(99), None);
    }
}

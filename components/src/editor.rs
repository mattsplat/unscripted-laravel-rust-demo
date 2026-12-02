//! Collaborative editor: a shared document that merges edits made offline.
//!
//! The document is a CRDT (a `yrs` text). The browser keeps a replica of it; each change in the
//! textarea becomes a small yrs update, which goes to the server with `sync`. The server keeps one
//! replica per room, merges the update with the same yrs code, and pushes it to the other pages
//! in the room (`docs.{room}`), which merge it into theirs.
//!
//! Offline, or with "Pause sync" on (offline, for two tabs on one machine), updates wait in
//! `pending`. When the page is back they go as one merged update, along with this replica's state
//! vector, and the server answers with what this replica lacks: concurrent edits from both sides
//! merge, and neither is lost.

use std::cell::RefCell;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use unscripted_ui::{Component, ServerError, actions, server};
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Doc, GetString, OffsetKind, Options, ReadTxn, Text, Transact, Update};

/// The name of the shared text in each room's document.
const TEXT: &str = "text";
/// The longest document the textarea takes.
const MAX_CHARS: usize = 10_000;
/// How many lines the activity log keeps.
const LOG_LINES: usize = 6;

#[derive(Serialize, Deserialize, Component)]
#[component(template = "templates/editor.html", layout = "demos.editor")]
pub struct Editor {
    /// The room typed in the box, kept in the address bar. Switched to (`joined`) once its
    /// document has loaded.
    #[url]
    pub room: String,
    /// The room whose document this is: the push topic follows it.
    joined: String,
    /// The textarea: always the replica's text.
    pub text: String,
    /// The document as `mount` loaded it (a yrs update, base64): the browser builds its replica
    /// from it once, then empties it, so it isn't sent back and forth with every keystroke.
    seed: String,
    /// Local updates (yrs v1, base64) the server hasn't confirmed yet.
    pending: Vec<String>,
    /// "Pause sync": acts offline, so two tabs on one machine can edit apart, then merge.
    paused: bool,
    online: bool,
    /// `live`, `paused` or `offline`: for the template.
    status: String,
    local_edits: u32,
    remote_edits: u32,
    /// What just happened, newest first.
    log: Vec<String>,
    problem: Option<String>,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            room: "lobby".into(),
            joined: "lobby".into(),
            text: String::new(),
            seed: String::new(),
            pending: Vec::new(),
            paused: false,
            online: true,
            status: "live".into(),
            local_edits: 0,
            remote_edits: 0,
            log: Vec::new(),
            problem: None,
        }
    }
}

thread_local! {
    /// This page's replica, and its room. A `Doc` isn't serde, so it lives here, not in the state.
    static REPLICA: RefCell<Option<(String, Doc)>> = const { RefCell::new(None) };
}

#[actions]
impl Editor {
    /// On the server: the room's document, so the first page shows it.
    async fn mount(&mut self) {
        self.room = clean_room(&self.room);
        self.joined = self.room.clone();
        let (seed, text) = server::open(&self.joined);
        self.seed = seed;
        self.text = text;
        self.refresh();
    }

    /// In the browser, after the textarea or the room box changes.
    async fn updated(&mut self, field: &str) {
        match field {
            "text" => self.typed().await,
            "room" => self.switch_room().await,
            _ => {}
        }
        self.refresh();
    }

    pub async fn toggle_pause(&mut self) {
        self.paused = !self.paused;
        if self.paused {
            self.note(
                "Sync paused: edits stay in this tab, and edits from elsewhere wait for you.",
            );
        } else {
            self.note("Sync resumed.");
            self.flush().await;
        }
        self.refresh();
    }

    #[on("offline")]
    pub fn went_offline(&mut self) {
        self.online = false;
        self.note("Lost the server: keep typing, edits are kept here.");
        self.refresh();
    }

    #[on("online")]
    pub async fn came_online(&mut self) {
        let was_offline = !self.online;
        self.online = true;
        if was_offline {
            self.note("Back online.");
        }
        self.flush().await;
        self.refresh();
    }

    /// Another page's update, pushed by the server.
    #[on(push = "docs.{joined}")]
    pub fn heard(&mut self, update: String) {
        // Paused acts offline: what's missed now comes with the next sync.
        if self.paused {
            return;
        }
        match self.merge_remote(&update) {
            Ok(true) => self.remote_edits += 1,
            Ok(false) => {}
            Err(error) => self.problem = Some(error),
        }
        self.refresh();
    }
}

impl Editor {
    /// The textarea changed: the difference becomes a yrs update, then goes to the server.
    async fn typed(&mut self) {
        let new_text: String = self.text.chars().take(MAX_CHARS).collect();
        let update = self.with_replica(|doc| apply_local(doc, &new_text));
        self.text = self.with_replica(text_of);
        if let Some(update) = update {
            self.local_edits += 1;
            self.pending.push(B64.encode(update));
            self.flush().await;
        }
    }

    /// Sends what's pending (as one merged update) with this replica's state vector, and merges
    /// the server's answer: what it has that this replica lacks. Does nothing while paused.
    async fn flush(&mut self) {
        if self.paused {
            return;
        }
        let count = self.pending.len();
        let update = match count {
            0 => None,
            1 => Some(self.pending[0].clone()),
            _ => match merge_updates(&self.pending) {
                Ok(merged) => Some(merged),
                Err(error) => {
                    self.problem = Some(error);
                    return;
                }
            },
        };
        let size = update
            .as_ref()
            .map_or(0, |u| B64.decode(u).map_or(0, |b| b.len()));
        let vector = self.with_replica(|doc| B64.encode(doc.transact().state_vector().encode_v1()));
        match sync(self.joined.clone(), update, vector).await {
            Ok(missed) => {
                self.online = true;
                self.problem = None;
                self.pending.drain(..count);
                if count > 1 {
                    self.note(&format!("Sent {count} queued edits as one {size}-byte update: the server merged them and passed them on."));
                }
                match self.merge_remote(&missed) {
                    Ok(true) => {
                        self.remote_edits += 1;
                        self.note("Caught up: merged the edits made elsewhere meanwhile.");
                    }
                    Ok(false) => {}
                    Err(error) => self.problem = Some(error),
                }
            }
            // Keep what's pending: it goes when the page is back (`online`).
            Err(error) if error.is_offline() => self.online = false,
            Err(error) => self.problem = Some(error.message),
        }
    }

    /// The room box changed: load that room's document, unless edits are waiting for this one.
    async fn switch_room(&mut self) {
        let room = clean_room(&self.room);
        if room == self.joined {
            self.room = room;
            return;
        }
        if !self.pending.is_empty() {
            self.room = self.joined.clone();
            self.problem = Some("Sync this room's edits before switching rooms.".into());
            return;
        }
        match load(room.clone()).await {
            Ok(seed) => {
                let doc = new_doc(random_client());
                if let Err(error) = apply_remote(&doc, &seed) {
                    self.problem = Some(error);
                    self.room = self.joined.clone();
                    return;
                }
                self.text = text_of(&doc);
                REPLICA.with(|r| *r.borrow_mut() = Some((room.clone(), doc)));
                self.seed.clear();
                self.room = room.clone();
                self.joined = room.clone();
                self.problem = None;
                self.note(&format!("Joined room “{room}”."));
            }
            Err(error) => {
                self.room = self.joined.clone();
                self.problem = Some(if error.is_offline() {
                    "Can't switch rooms offline.".into()
                } else {
                    error.message
                });
            }
        }
    }

    /// Merges an update from elsewhere. Whether the text changed.
    fn merge_remote(&mut self, update: &str) -> Result<bool, String> {
        let text = self.with_replica(|doc| apply_remote(doc, update).map(|()| text_of(doc)))?;
        if text == self.text {
            return Ok(false);
        }
        // The page keeps the caret where it was (see the view's script).
        unscripted_ui::dispatch("editor-remote", ());
        self.text = text;
        Ok(true)
    }

    /// Runs `f` with this page's replica, built from `seed` the first time.
    fn with_replica<R>(&mut self, f: impl FnOnce(&Doc) -> R) -> R {
        let joined = self.joined.clone();
        let seed = std::mem::take(&mut self.seed);
        REPLICA.with(|replica| {
            let mut replica = replica.borrow_mut();
            if replica.as_ref().is_none_or(|(room, _)| *room != joined) {
                let doc = new_doc(random_client());
                let _ = apply_remote(&doc, &seed);
                *replica = Some((joined, doc));
            }
            f(&replica.as_ref().expect("built above").1)
        })
    }

    fn note(&mut self, line: &str) {
        self.log.insert(0, line.to_owned());
        self.log.truncate(LOG_LINES);
    }

    fn refresh(&mut self) {
        self.status = if self.paused {
            "paused"
        } else if !self.online {
            "offline"
        } else {
            "live"
        }
        .into();
    }
}

// ---- The CRDT: the same code in the browser, on the server and in the tests -------------------

/// A replica that counts text positions in UTF-16 units, as browsers do.
pub fn new_doc(client_id: u64) -> Doc {
    let mut options = Options::with_client_id(client_id);
    options.offset_kind = OffsetKind::Utf16;
    Doc::with_options(options)
}

pub fn text_of(doc: &Doc) -> String {
    let text = doc.get_or_insert_text(TEXT);
    text.get_string(&doc.transact())
}

/// The one change between two texts, from their common start and end: where (in characters),
/// how many characters went, and what came in. `None` if they're the same.
pub fn diff(old: &str, new: &str) -> Option<(usize, usize, String)> {
    let old: Vec<char> = old.chars().collect();
    let new: Vec<char> = new.chars().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let rest = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(rest)
        .take_while(|(a, b)| a == b)
        .count();
    let removed = old.len() - prefix - suffix;
    let inserted: String = new[prefix..new.len() - suffix].iter().collect();
    if removed == 0 && inserted.is_empty() {
        None
    } else {
        Some((prefix, removed, inserted))
    }
}

/// Makes the replica's text `new_text`, and returns the yrs update that does it, if it changed.
pub fn apply_local(doc: &Doc, new_text: &str) -> Option<Vec<u8>> {
    let text = doc.get_or_insert_text(TEXT);
    let old_text = text_of(doc);
    let (at, removed, inserted) = diff(&old_text, new_text)?;
    // The diff counts characters (so it never splits one); the replica counts UTF-16 units.
    let units =
        |chars: &mut dyn Iterator<Item = char>| chars.map(|c| c.len_utf16() as u32).sum::<u32>();
    let at16 = units(&mut old_text.chars().take(at));
    let removed16 = units(&mut old_text.chars().skip(at).take(removed));
    let mut txn = doc.transact_mut();
    if removed16 > 0 {
        text.remove_range(&mut txn, at16, removed16);
    }
    if !inserted.is_empty() {
        text.insert(&mut txn, at16, &inserted);
    }
    // The transaction's own changes: its new items and what it deleted.
    Some(txn.encode_update_v1())
}

/// Merges a base64 yrs update into the replica. Merging the same update twice changes nothing.
pub fn apply_remote(doc: &Doc, update_b64: &str) -> Result<(), String> {
    if update_b64.is_empty() {
        return Ok(());
    }
    let bytes = B64
        .decode(update_b64)
        .map_err(|e| format!("not base64: {e}"))?;
    let update = Update::decode_v1(&bytes).map_err(|e| format!("not a yrs update: {e}"))?;
    doc.transact_mut()
        .apply_update(update)
        .map_err(|e| format!("didn't merge: {e}"))
}

/// Several base64 updates as one.
pub fn merge_updates(updates: &[String]) -> Result<String, String> {
    let bytes: Vec<Vec<u8>> = updates
        .iter()
        .map(|u| B64.decode(u))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    yrs::merge_updates_v1(bytes)
        .map(|merged| B64.encode(merged))
        .map_err(|e| e.to_string())
}

/// Lowercase letters, digits and dashes, up to 24: `lobby` if that leaves nothing.
pub fn clean_room(room: &str) -> String {
    let room: String = room
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(24)
        .collect();
    if room.is_empty() {
        "lobby".into()
    } else {
        room
    }
}

/// A client id for a new replica: each must differ from every other in the room.
fn random_client() -> u64 {
    let mut bytes = [0u8; 4];
    if getrandom::getrandom(&mut bytes).is_err() {
        // No randomness to be had: the clock's nanoseconds will do for a demo.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        bytes = nanos.to_le_bytes();
    }
    u64::from(u32::from_le_bytes(bytes)).max(1)
}

// ---- Server functions -------------------------------------------------------------------------

/// Merges `update` (if any) into the room's document, passes it on to the room's other pages,
/// and answers with what the caller's replica (`state_vector`) lacks.
#[server]
pub async fn sync(
    room: String,
    update: Option<String>,
    state_vector: String,
) -> Result<String, ServerError> {
    let room = clean_room(&room);
    if update.as_ref().is_some_and(|u| u.len() > 200_000) {
        return Err(ServerError::new(413, "That update is too big."));
    }
    let vector = B64
        .decode(&state_vector)
        .map_err(|_| ServerError::new(422, "The state vector isn't base64."))?;
    let vector = yrs::StateVector::decode_v1(&vector)
        .map_err(|_| ServerError::new(422, "That isn't a state vector."))?;
    let missed = server::with_room(&room, |doc| {
        if let Some(update) = &update {
            apply_remote(doc, update).map_err(|e| ServerError::new(422, e))?;
        }
        Ok::<_, ServerError>(B64.encode(doc.transact().encode_diff_v1(&vector)))
    })?;
    if let Some(update) = update {
        unscripted_ui::publish_to_others(format!("docs.{room}"), update);
    }
    Ok(missed)
}

/// The room's whole document, as one update: a new replica starts from it.
#[server]
pub async fn load(room: String) -> Result<String, ServerError> {
    Ok(server::open(&clean_room(&room)).0)
}

/// What the server keeps: one document per room, in memory. The browser build never sees this.
#[cfg(not(target_arch = "wasm32"))]
mod server {
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};

    use base64::Engine;
    use yrs::{Doc, ReadTxn, StateVector, Text, Transact};

    use super::{B64, TEXT, new_doc, random_client, text_of};

    /// Rooms beyond this many share the last one's fate: the oldest isn't dropped, new ones are refused.
    const MAX_ROOMS: usize = 100;
    static ROOMS: LazyLock<Mutex<HashMap<String, Doc>>> = LazyLock::new(Default::default);

    const WELCOME: &str = "Welcome to the shared document.\n\nOpen this page in a second tab and type in both. Then press “Pause sync” in each, \
make different edits in each, and resume: both sets of edits survive the merge.\n";

    pub fn with_room<R>(room: &str, f: impl FnOnce(&Doc) -> R) -> R {
        let mut rooms = ROOMS.lock().unwrap_or_else(|e| e.into_inner());
        if !rooms.contains_key(room) && rooms.len() >= MAX_ROOMS {
            // Out of rooms: an empty, unsaved document.
            return f(&new_doc(random_client()));
        }
        let doc = rooms.entry(room.to_owned()).or_insert_with(|| {
            let doc = new_doc(random_client());
            if room == "lobby" {
                let text = doc.get_or_insert_text(TEXT);
                text.insert(&mut doc.transact_mut(), 0, WELCOME);
            }
            doc
        });
        f(doc)
    }

    /// The room's whole document (base64 update) and its text.
    pub fn open(room: &str) -> (String, String) {
        with_room(room, |doc| {
            // One transaction at a time: yrs's locks wait for each other.
            let text = text_of(doc);
            (
                B64.encode(
                    doc.transact()
                        .encode_state_as_update_v1(&StateVector::default()),
                ),
                text,
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays `update` from one replica into another, as the server does.
    fn send(from: &Doc, to: &Doc) {
        let vector = to.transact().state_vector();
        let update = from.transact().encode_diff_v1(&vector);
        apply_remote(to, &B64.encode(update)).unwrap();
    }

    #[test]
    fn diffs_find_the_one_change() {
        assert_eq!(diff("hello", "hello"), None);
        assert_eq!(diff("hello", "help me"), Some((3, 2, "p me".into())));
        assert_eq!(diff("abc", "abXc"), Some((2, 0, "X".into())));
        assert_eq!(diff("abc", "ac"), Some((1, 1, String::new())));
        assert_eq!(diff("", "new"), Some((0, 0, "new".into())));
        assert_eq!(diff("gone", ""), Some((0, 4, String::new())));
        // Repeated letters: the prefix and suffix don't overlap.
        assert_eq!(diff("aaa", "aaaa"), Some((3, 0, "a".into())));
        assert_eq!(diff("aaaa", "aa"), Some((2, 2, String::new())));
        // Positions count characters, not bytes.
        assert_eq!(diff("café ok", "café, ok"), Some((4, 0, ",".into())));
    }

    #[test]
    fn local_edits_become_updates_another_replica_can_merge() {
        let (a, b) = (new_doc(1), new_doc(2));
        for next in [
            "hello",
            "hello world",
            "héllo world!",
            "héllo 😀 world!",
            "héllo 😁 world!",
            "😁!",
            "",
        ] {
            let update = apply_local(&a, next).expect("it changed");
            assert_eq!(text_of(&a), next);
            apply_remote(&b, &B64.encode(update)).unwrap();
            assert_eq!(text_of(&b), next);
        }
        assert!(apply_local(&a, "").is_none());
    }

    #[test]
    fn edits_made_apart_merge_without_losing_either() {
        let server = new_doc(1);
        apply_local(&server, "The quick fox.\n").unwrap();
        let (a, b) = (new_doc(2), new_doc(3));
        send(&server, &a);
        send(&server, &b);

        // Both offline: each keeps its updates as pending, as the component does.
        let pending_a: Vec<String> = ["The quick brown fox.\n", "The quick brown fox jumps.\n"]
            .iter()
            .map(|t| B64.encode(apply_local(&a, t).unwrap()))
            .collect();
        let pending_b: Vec<String> = ["A quick fox.\n", "A quick fox.\nThe end.\n"]
            .iter()
            .map(|t| B64.encode(apply_local(&b, t).unwrap()))
            .collect();

        // Back online, in either order: each sends its merged pending updates, then catches up.
        apply_remote(&server, &merge_updates(&pending_b).unwrap()).unwrap();
        apply_remote(&server, &merge_updates(&pending_a).unwrap()).unwrap();
        send(&server, &a);
        send(&server, &b);

        let merged = text_of(&server);
        assert_eq!(text_of(&a), merged);
        assert_eq!(text_of(&b), merged);
        assert_eq!(merged, "A quick brown fox jumps.\nThe end.\n");
    }

    #[test]
    fn merging_twice_changes_nothing() {
        let (a, b) = (new_doc(1), new_doc(2));
        let update = B64.encode(apply_local(&a, "once").unwrap());
        apply_remote(&b, &update).unwrap();
        apply_remote(&b, &update).unwrap();
        assert_eq!(text_of(&b), "once");
    }

    #[test]
    fn a_new_replica_starts_from_the_rooms_document() {
        let (seed, text) = server::open("lobby");
        assert!(text.starts_with("Welcome"));
        let replica = new_doc(7);
        apply_remote(&replica, &seed).unwrap();
        assert_eq!(text_of(&replica), text);
    }

    #[test]
    fn rooms_are_cleaned() {
        assert_eq!(clean_room("  My Room! "), "my-room");
        assert_eq!(clean_room("???"), "lobby");
        assert_eq!(clean_room(&"x".repeat(40)).len(), 24);
    }
}

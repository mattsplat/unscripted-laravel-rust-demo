//! End-to-end encrypted chat: keys are made and kept in the browser; the server relays ciphertext.
//!
//! Each tab makes an x25519 keypair in the wasm when it appears (`u-init="start"`), keeps the
//! secret half in a thread-local (never in component state, which goes to the page's JS and
//! round-trips through JSON), and joins the room with only its public key. A message is sealed
//! once per member with `crypto_box` (the sender's secret key, the recipient's public key and a
//! random nonce), and the server stores and relays those envelopes without being able to open
//! them. The page shows what the server sees next to what only the members can read.
//!
//! What this doesn't do: the server hands out the public keys, and nothing checks them for you,
//! so a malicious server could give everyone its own key and read along. Comparing the safety
//! numbers out of band is how you'd catch that. Keys live as long as the tab: a reload is a new
//! identity, and what was sealed to the old key can't be opened again.

use serde::{Deserialize, Serialize};
use unscripted_ui::{Component, ServerError, actions, server};

/// The one room this demo has.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const LOBBY: &str = "lobby";
/// How many of the server's envelopes, and lines of chat, a page keeps.
const KEEP: usize = 30;
const MAX_TEXT: usize = 500;

// ---- What goes over the wire: public keys and ciphertext only ---------------------------------

/// A member, as the server keeps and relays them: no secrets.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Member {
    pub id: u64,
    pub name: String,
    /// The x25519 public key, base64.
    pub public_key: String,
}

/// One copy of a message, sealed to one member.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Envelope {
    pub to: u64,
    /// 24 random bytes, base64.
    pub nonce: String,
    /// The `crypto_box` ciphertext (XSalsa20-Poly1305), base64.
    pub ciphertext: String,
}

/// A message as the server stores and relays it: who sent it, and an envelope per member.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Sealed {
    pub id: u64,
    pub from: u64,
    pub envelopes: Vec<Envelope>,
}

/// What joining the room returns.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Joined {
    pub id: u64,
    /// Proves to the server that later calls come from this member (it can't read anything).
    pub token: String,
    pub members: Vec<Member>,
    /// What the room's server has kept: sealed to earlier members' keys.
    pub sealed: Vec<Sealed>,
}

/// What the server pushes to the room.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "snake_case")]
pub enum News {
    Roster(Vec<Member>),
    Sealed(Sealed),
}

// ---- The component -------------------------------------------------------------------------

/// Who this tab is in the room. The secret key isn't here: it's in `keys`.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Me {
    pub id: u64,
    pub token: String,
    pub public_key: String,
}

/// A member as this page shows them, with a safety number worked out here, from the key.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Shown {
    pub id: u64,
    pub name: String,
    pub public_key: String,
    pub fingerprint: String,
    pub me: bool,
}

/// A line of the chat: `mine`, `theirs`, `notice`, or `broken` (failed to decrypt).
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Line {
    pub key: String,
    pub who: String,
    pub text: String,
    pub kind: String,
}

/// One envelope in the "what the server sees" panel.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct WireEnvelope {
    pub to: u64,
    pub to_name: String,
    pub nonce: String,
    pub ciphertext: String,
    pub for_me: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Wire {
    pub id: u64,
    pub from: u64,
    pub from_name: String,
    pub envelopes: Vec<WireEnvelope>,
}

#[derive(Serialize, Deserialize, Default, Component)]
#[component(template = "templates/secret_chat.html", layout = "demos.secret_chat")]
pub struct SecretChat {
    pub room: String,
    pub name: String,
    pub draft: String,
    me: Option<Me>,
    members: Vec<Shown>,
    lines: Vec<Line>,
    wire: Vec<Wire>,
    /// Envelopes the server kept from before this key existed: no one here can open them.
    sealed_before: usize,
    problem: Option<String>,
    seq: u64,
}

#[actions]
impl SecretChat {
    /// On the server, before the first render: no keys here, only a room and a name.
    async fn mount(&mut self) {
        self.room = LOBBY.into();
        self.name = keys::random_name();
    }

    /// In the browser, when the chat appears: make a keypair, and join with its public half.
    pub async fn start(&mut self) {
        if self.me.is_some() {
            return;
        }
        let public_key = keys::generate();
        self.join_with(public_key).await;
    }

    /// Sealed once per member, here, then handed to the server.
    pub async fn send(&mut self) -> Result<(), ServerError> {
        let text = self.draft.trim().to_owned();
        if text.is_empty() {
            return Err(ServerError::invalid("draft", "Say something first."));
        }
        if text.chars().count() > MAX_TEXT {
            return Err(ServerError::invalid(
                "draft",
                format!("Keep it under {MAX_TEXT} characters."),
            ));
        }
        let Some(me) = self.me.clone() else {
            self.problem = Some("Still making your key: try again in a moment.".into());
            return Ok(());
        };
        let envelopes: Vec<Envelope> = self
            .members
            .iter()
            .filter_map(|member| {
                let (nonce, ciphertext) = keys::seal(&member.public_key, &text)?;
                Some(Envelope {
                    to: member.id,
                    nonce,
                    ciphertext,
                })
            })
            .collect();
        match post_sealed(self.room.clone(), me.id, me.token.clone(), envelopes).await {
            Ok(sealed) => {
                self.receive(sealed);
                self.draft.clear();
                self.problem = None;
            }
            Err(error) if error.is_offline() => {
                self.problem = Some("Offline: your message is still in the box.".into())
            }
            Err(error) if error.status == 401 => {
                self.problem =
                    Some("The server had forgotten you: joined again. Send it once more.".into());
                self.rejoin().await;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// Takes the name in the box. The key stays the same.
    pub async fn rename(&mut self) {
        let Some(me) = self.me.clone() else { return };
        match rename_member(self.room.clone(), me.id, me.token, self.name.clone()).await {
            Ok(members) => {
                self.set_roster(members, false);
                self.problem = None;
            }
            Err(error) => self.problem = Some(error.message),
        }
    }

    /// Throws the key away and makes another, as a reload does: what was sealed to the old
    /// key can't be opened any more, and the others see a new safety number.
    pub async fn new_identity(&mut self) {
        if let Some(me) = self.me.take() {
            let _ = leave_room(self.room.clone(), me.id, me.token).await;
        }
        self.lines.clear();
        self.wire.clear();
        let public_key = keys::generate();
        self.join_with(public_key).await;
        self.notice(
            "You have a new key. Messages sealed to your old one can't be opened here any more."
                .into(),
        );
    }

    /// Every 20 seconds: the server can't see a tab close, so it forgets members it hasn't heard
    /// from in two minutes.
    pub async fn ping(&mut self) {
        let Some(me) = self.me.clone() else { return };
        match ping_room(self.room.clone(), me.id, me.token).await {
            Ok(true) | Err(_) => {}
            // Forgotten (a hidden tab's timers slow down): same key, new seat.
            Ok(false) => self.rejoin().await,
        }
    }

    #[on(push = "secret.{room}")]
    pub fn heard(&mut self, news: News) {
        match news {
            News::Roster(members) => self.set_roster(members, true),
            News::Sealed(sealed) => self.receive(sealed),
        }
    }
}

impl SecretChat {
    async fn join_with(&mut self, public_key: String) {
        match join_room(self.room.clone(), self.name.clone(), public_key.clone()).await {
            Ok(joined) => {
                self.me = Some(Me {
                    id: joined.id,
                    token: joined.token,
                    public_key,
                });
                self.set_roster(joined.members, false);
                self.sealed_before = joined.sealed.iter().map(|s| s.envelopes.len()).sum();
                for sealed in joined.sealed {
                    self.receive(sealed);
                }
                self.problem = None;
            }
            Err(error) if error.is_offline() => {
                self.problem = Some(
                    "Offline: your key is made, but you can't join until the server is back."
                        .into(),
                )
            }
            Err(error) => self.problem = Some(error.message),
        }
    }

    async fn rejoin(&mut self) {
        self.me = None;
        if let Some(public_key) = keys::public() {
            self.join_with(public_key).await;
        }
    }

    /// The roster changed: work out each safety number here, and say who came and went.
    fn set_roster(&mut self, members: Vec<Member>, announce: bool) {
        let my_id = self.me.as_ref().map(|me| me.id);
        if announce && my_id.is_some() {
            for gone in self
                .members
                .iter()
                .filter(|old| !members.iter().any(|m| m.id == old.id))
            {
                let line = format!("{} left.", gone.name);
                self.lines.push(Line {
                    key: String::new(),
                    who: String::new(),
                    text: line,
                    kind: "notice".into(),
                });
            }
            for new in members
                .iter()
                .filter(|m| !self.members.iter().any(|old| old.id == m.id) && Some(m.id) != my_id)
            {
                let line = format!(
                    "{} joined with safety number {}.",
                    new.name,
                    keys::fingerprint(&new.public_key)
                );
                self.lines.push(Line {
                    key: String::new(),
                    who: String::new(),
                    text: line,
                    kind: "notice".into(),
                });
            }
            self.number_lines();
        }
        self.members = members
            .into_iter()
            .map(|m| Shown {
                fingerprint: keys::fingerprint(&m.public_key),
                me: Some(m.id) == my_id,
                id: m.id,
                name: m.name,
                public_key: m.public_key,
            })
            .collect();
    }

    /// An envelope bundle arrived: keep it as the server saw it, and open the one sealed to us.
    fn receive(&mut self, sealed: Sealed) {
        if self.wire.iter().any(|w| w.id == sealed.id) {
            return;
        }
        let my_id = self.me.as_ref().map(|me| me.id);
        let name_of = |id: u64| {
            self.members
                .iter()
                .find(|m| m.id == id)
                .map_or_else(|| format!("member #{id}"), |m| m.name.clone())
        };
        let sender = self.members.iter().find(|m| m.id == sealed.from).cloned();
        let wire = Wire {
            id: sealed.id,
            from: sealed.from,
            from_name: name_of(sealed.from),
            envelopes: sealed
                .envelopes
                .iter()
                .map(|e| WireEnvelope {
                    to: e.to,
                    to_name: name_of(e.to),
                    nonce: e.nonce.clone(),
                    ciphertext: e.ciphertext.clone(),
                    for_me: Some(e.to) == my_id,
                })
                .collect(),
        };
        self.wire.insert(0, wire);
        self.wire.truncate(KEEP);

        // Sealed before this key existed, or to someone else: nothing to show in the chat.
        let Some(envelope) = sealed.envelopes.iter().find(|e| Some(e.to) == my_id) else {
            return;
        };
        let key = format!("m{}", sealed.id);
        let line = match sender
            .as_ref()
            .and_then(|s| keys::open(&s.public_key, &envelope.nonce, &envelope.ciphertext))
        {
            Some(text) => Line {
                key,
                who: sender.map(|s| s.name).unwrap_or_default(),
                text,
                kind: if Some(sealed.from) == my_id {
                    "mine"
                } else {
                    "theirs"
                }
                .into(),
            },
            None => Line {
                key,
                who: name_of(sealed.from),
                text: if sender.is_some() {
                    "This envelope didn't open: it was changed, or wasn't sealed by the key the server says this sender has.".into()
                } else {
                    "This envelope's sender isn't in the roster, so there's no key to check it with.".into()
                },
                kind: "broken".into(),
            },
        };
        self.lines.push(line);
        self.number_lines();
    }

    fn notice(&mut self, text: String) {
        self.lines.push(Line {
            key: String::new(),
            who: String::new(),
            text,
            kind: "notice".into(),
        });
        self.number_lines();
    }

    /// Gives notices a `u-key`, and keeps the last `KEEP` lines.
    fn number_lines(&mut self) {
        for line in self.lines.iter_mut().filter(|l| l.key.is_empty()) {
            self.seq += 1;
            line.key = format!("n{}", self.seq);
        }
        let extra = self.lines.len().saturating_sub(KEEP);
        self.lines.drain(..extra);
    }
}

// ---- The keys: made, kept and used in the browser ----------------------------------------------

mod keys {
    use std::cell::RefCell;

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as B64;
    use crypto_box::aead::{Aead, AeadCore, OsRng};
    use crypto_box::{Nonce, PublicKey, SalsaBox, SecretKey};

    // The secret key, for this tab's lifetime. The browser is single-threaded, so a thread-local
    // is the whole wasm instance. It's outside component state on purpose: state is serialized to
    // JSON for the page on every render. (The server build compiles this too, but only browser
    // actions touch it.) `OsRng` is getrandom: in the browser, WASI's `random_get`, which the
    // page runtime fills from `crypto.getRandomValues`.
    thread_local! {
        static SECRET: RefCell<Option<SecretKey>> = const { RefCell::new(None) };
    }

    /// Makes a new keypair, replacing any old one, and returns its public half (base64).
    pub fn generate() -> String {
        let secret = SecretKey::generate(&mut OsRng);
        let public = B64.encode(secret.public_key().as_bytes());
        SECRET.with(|s| *s.borrow_mut() = Some(secret));
        public
    }

    pub fn public() -> Option<String> {
        SECRET.with(|s| {
            s.borrow()
                .as_ref()
                .map(|secret| B64.encode(secret.public_key().as_bytes()))
        })
    }

    pub fn seal(to: &str, text: &str) -> Option<(String, String)> {
        SECRET.with(|s| {
            s.borrow()
                .as_ref()
                .and_then(|secret| seal_with(secret, to, text))
        })
    }

    pub fn open(from: &str, nonce: &str, ciphertext: &str) -> Option<String> {
        SECRET.with(|s| {
            s.borrow()
                .as_ref()
                .and_then(|secret| open_with(secret, from, nonce, ciphertext))
        })
    }

    pub fn public_key(text: &str) -> Option<PublicKey> {
        let bytes: [u8; 32] = B64.decode(text).ok()?.try_into().ok()?;
        Some(PublicKey::from(bytes))
    }

    /// Seals `text` for the holder of `to`'s secret key, from ours: `(nonce, ciphertext)`.
    pub fn seal_with(secret: &SecretKey, to: &str, text: &str) -> Option<(String, String)> {
        let sealer = SalsaBox::new(&public_key(to)?, secret);
        let nonce = SalsaBox::generate_nonce(&mut OsRng);
        let ciphertext = sealer.encrypt(&nonce, text.as_bytes()).ok()?;
        Some((B64.encode(nonce), B64.encode(ciphertext)))
    }

    /// Opens what `from` sealed to us. `None` if it was changed, or sealed by another key.
    pub fn open_with(
        secret: &SecretKey,
        from: &str,
        nonce: &str,
        ciphertext: &str,
    ) -> Option<String> {
        let opener = SalsaBox::new(&public_key(from)?, secret);
        let nonce = B64.decode(nonce).ok()?;
        if nonce.len() != 24 {
            return None;
        }
        let plain = opener
            .decrypt(
                Nonce::from_slice(&nonce),
                B64.decode(ciphertext).ok()?.as_slice(),
            )
            .ok()?;
        String::from_utf8(plain).ok()
    }

    /// A safety number to read aloud: 30 digits in groups of five, from the key's first 30 bytes
    /// (five bytes per group, as Signal's are made). Worked out by each page from the key it was
    /// given, so two people comparing them would see a swapped key. A forger would need to make
    /// a key whose number matches, about 2^100 tries. Not a valid key: "unreadable key".
    pub fn fingerprint(public: &str) -> String {
        let Some(key) = public_key(public) else {
            return "unreadable key".into();
        };
        key.as_bytes()[..30]
            .chunks(5)
            .map(|chunk| {
                let n = chunk.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b));
                format!("{:05}", n % 100_000)
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// A name to start with. Not secret, so the server makes it (in `mount`).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub fn random_name() -> String {
        const ANIMALS: [&str; 12] = [
            "Otter", "Heron", "Lynx", "Badger", "Wren", "Marten", "Ibex", "Puffin", "Gecko",
            "Bison", "Tern", "Okapi",
        ];
        let mut bytes = [0u8; 2];
        let _ = getrandom::getrandom(&mut bytes);
        format!(
            "{} {}",
            ANIMALS[usize::from(bytes[0]) % ANIMALS.len()],
            10 + usize::from(bytes[1]) % 90
        )
    }
}

// ---- The server: a roster and envelopes it can't open ---------------------------------------------

#[server]
pub async fn join_room(
    room: String,
    name: String,
    public_key: String,
) -> Result<Joined, ServerError> {
    check_room(&room)?;
    if keys::public_key(&public_key).is_none() {
        return Err(ServerError::new(422, "That isn't an x25519 public key."));
    }
    let joined = server::join(&room, clean_name(&name), public_key)?;
    unscripted_ui::publish_to_others(
        format!("secret.{room}"),
        News::Roster(joined.members.clone()),
    );
    Ok(joined)
}

#[server]
pub async fn post_sealed(
    room: String,
    from: u64,
    token: String,
    envelopes: Vec<Envelope>,
) -> Result<Sealed, ServerError> {
    check_room(&room)?;
    let (sealed, pruned) = server::post(&room, from, &token, envelopes)?;
    if let Some(members) = pruned {
        unscripted_ui::publish(format!("secret.{room}"), News::Roster(members));
    }
    unscripted_ui::publish_to_others(format!("secret.{room}"), News::Sealed(sealed.clone()));
    Ok(sealed)
}

#[server]
pub async fn rename_member(
    room: String,
    id: u64,
    token: String,
    name: String,
) -> Result<Vec<Member>, ServerError> {
    check_room(&room)?;
    let members = server::rename(&room, id, &token, clean_name(&name))?;
    unscripted_ui::publish_to_others(format!("secret.{room}"), News::Roster(members.clone()));
    Ok(members)
}

#[server]
pub async fn leave_room(room: String, id: u64, token: String) -> Result<(), ServerError> {
    check_room(&room)?;
    let members = server::leave(&room, id, &token)?;
    unscripted_ui::publish_to_others(format!("secret.{room}"), News::Roster(members));
    Ok(())
}

/// Whether the server still has this member, and a sign of life if it does.
#[server]
pub async fn ping_room(room: String, id: u64, token: String) -> Result<bool, ServerError> {
    check_room(&room)?;
    let (here, pruned) = server::ping(&room, id, &token);
    if let Some(members) = pruned {
        unscripted_ui::publish(format!("secret.{room}"), News::Roster(members));
    }
    Ok(here)
}

#[cfg(not(target_arch = "wasm32"))]
fn check_room(room: &str) -> Result<(), ServerError> {
    if room == LOBBY {
        Ok(())
    } else {
        Err(ServerError::new(404, "There's only the lobby."))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn clean_name(name: &str) -> String {
    let name: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(24)
        .collect();
    if name.is_empty() {
        "Someone".into()
    } else {
        name
    }
}

/// What the server keeps, in memory: names, public keys, and envelopes it can't open.
#[cfg(not(target_arch = "wasm32"))]
mod server {
    use std::collections::{HashMap, VecDeque};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant};

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as B64;
    use unscripted_ui::ServerError;

    use super::{Envelope, Joined, KEEP, Member, Sealed};

    /// A member the server hasn't heard from in this long has closed their tab.
    const STALE: Duration = Duration::from_secs(120);
    const MAX_MEMBERS: usize = 20;
    /// A 500-character message sealed and in base64 is under 2.1 KB.
    const MAX_CIPHERTEXT: usize = 4096;

    struct Seat {
        member: Member,
        token: String,
        seen: Instant,
    }

    #[derive(Default)]
    struct Room {
        seats: Vec<Seat>,
        sealed: VecDeque<Sealed>,
    }

    impl Room {
        fn members(&self) -> Vec<Member> {
            self.seats.iter().map(|seat| seat.member.clone()).collect()
        }

        /// Forgets stale members: the roster, if that changed it.
        fn prune(&mut self) -> Option<Vec<Member>> {
            let before = self.seats.len();
            self.seats.retain(|seat| seat.seen.elapsed() < STALE);
            (self.seats.len() != before).then(|| self.members())
        }

        fn seat(&mut self, id: u64, token: &str) -> Result<&mut Seat, ServerError> {
            self.seats
                .iter_mut()
                .find(|seat| seat.member.id == id && seat.token == token)
                .ok_or_else(|| ServerError::new(401, "You're not in this room any more."))
        }
    }

    static NEXT: AtomicU64 = AtomicU64::new(1);
    static ROOMS: LazyLock<Mutex<HashMap<String, Room>>> = LazyLock::new(Default::default);

    fn with_room<T>(name: &str, f: impl FnOnce(&mut Room) -> T) -> T {
        let mut rooms = ROOMS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(rooms.entry(name.to_owned()).or_default())
    }

    fn token() -> String {
        let mut bytes = [0u8; 18];
        getrandom::getrandom(&mut bytes).expect("the system has randomness");
        B64.encode(bytes)
    }

    pub fn join(room: &str, name: String, public_key: String) -> Result<Joined, ServerError> {
        with_room(room, |room| {
            room.prune();
            if room.seats.len() >= MAX_MEMBERS {
                return Err(ServerError::new(
                    429,
                    "The room is full: try again in a couple of minutes.",
                ));
            }
            let member = Member {
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                name,
                public_key,
            };
            let token = token();
            room.seats.push(Seat {
                member: member.clone(),
                token: token.clone(),
                seen: Instant::now(),
            });
            Ok(Joined {
                id: member.id,
                token,
                members: room.members(),
                sealed: room.sealed.iter().cloned().collect(),
            })
        })
    }

    /// Keeps and returns the envelopes, if each is to a member and looks like ciphertext.
    pub fn post(
        room: &str,
        from: u64,
        token: &str,
        envelopes: Vec<Envelope>,
    ) -> Result<(Sealed, Option<Vec<Member>>), ServerError> {
        with_room(room, |room| {
            let pruned = room.prune();
            room.seat(from, token)?.seen = Instant::now();
            if envelopes.is_empty() {
                return Err(ServerError::new(422, "No envelopes to send."));
            }
            for (i, envelope) in envelopes.iter().enumerate() {
                let to_a_member = room.seats.iter().any(|seat| seat.member.id == envelope.to);
                let once = !envelopes[..i].iter().any(|other| other.to == envelope.to);
                let nonce = B64.decode(&envelope.nonce).is_ok_and(|n| n.len() == 24);
                let fits = envelope.ciphertext.len() <= MAX_CIPHERTEXT
                    && B64.decode(&envelope.ciphertext).is_ok();
                if !(to_a_member && once && nonce && fits) {
                    return Err(ServerError::new(
                        422,
                        "An envelope is addressed to someone who isn't here, or isn't ciphertext.",
                    ));
                }
            }
            let sealed = Sealed {
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                from,
                envelopes,
            };
            room.sealed.push_back(sealed.clone());
            while room.sealed.len() > KEEP {
                room.sealed.pop_front();
            }
            Ok((sealed, pruned))
        })
    }

    pub fn rename(
        room: &str,
        id: u64,
        token: &str,
        name: String,
    ) -> Result<Vec<Member>, ServerError> {
        with_room(room, |room| {
            let seat = room.seat(id, token)?;
            seat.member.name = name;
            seat.seen = Instant::now();
            Ok(room.members())
        })
    }

    pub fn leave(room: &str, id: u64, token: &str) -> Result<Vec<Member>, ServerError> {
        with_room(room, |room| {
            room.seat(id, token)?;
            room.seats.retain(|seat| seat.member.id != id);
            Ok(room.members())
        })
    }

    pub fn ping(room: &str, id: u64, token: &str) -> (bool, Option<Vec<Member>>) {
        with_room(room, |room| {
            let pruned = room.prune();
            let here = room
                .seat(id, token)
                .map(|seat| seat.seen = Instant::now())
                .is_ok();
            (here, pruned)
        })
    }
}

#[cfg(test)]
mod tests {
    use crypto_box::SecretKey;
    use crypto_box::aead::OsRng;

    use super::keys::*;

    fn b64(secret: &SecretKey) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(secret.public_key().as_bytes())
    }

    #[test]
    fn a_message_sealed_to_several_members_opens_for_each_and_only_with_the_right_keys() {
        let (ann, bob, cat) = (
            SecretKey::generate(&mut OsRng),
            SecretKey::generate(&mut OsRng),
            SecretKey::generate(&mut OsRng),
        );
        let eve = SecretKey::generate(&mut OsRng);
        let mut envelopes = Vec::new();
        for to in [&ann, &bob, &cat] {
            envelopes.push((to, seal_with(&ann, &b64(to), "meet at noon").unwrap()));
        }
        // Each nonce is fresh, so the same text seals differently each time.
        assert_ne!(envelopes[0].1, envelopes[1].1);
        for (to, (nonce, ciphertext)) in &envelopes {
            assert_eq!(
                open_with(to, &b64(&ann), nonce, ciphertext).as_deref(),
                Some("meet at noon")
            );
            // Someone else, or the wrong sender's key, can't open it.
            assert_eq!(open_with(&eve, &b64(&ann), nonce, ciphertext), None);
            assert_eq!(open_with(to, &b64(&eve), nonce, ciphertext), None);
        }
        // Bob's envelope isn't Cat's.
        let (nonce, ciphertext) = &envelopes[1].1;
        assert_eq!(open_with(&cat, &b64(&ann), nonce, ciphertext), None);
    }

    #[test]
    fn a_changed_envelope_doesnt_open() {
        use base64::Engine;
        let b64e = base64::engine::general_purpose::STANDARD;
        let (ann, bob) = (
            SecretKey::generate(&mut OsRng),
            SecretKey::generate(&mut OsRng),
        );
        let (nonce, ciphertext) = seal_with(&ann, &b64(&bob), "pay 10").unwrap();
        let mut bytes = b64e.decode(&ciphertext).unwrap();
        bytes[20] ^= 1;
        assert_eq!(
            open_with(&bob, &b64(&ann), &nonce, &b64e.encode(&bytes)),
            None
        );
        let mut nonce_bytes = b64e.decode(&nonce).unwrap();
        nonce_bytes[0] ^= 1;
        assert_eq!(
            open_with(&bob, &b64(&ann), &b64e.encode(&nonce_bytes), &ciphertext),
            None
        );
        assert_eq!(
            open_with(&bob, &b64(&ann), "not base64!", &ciphertext),
            None
        );
        assert_eq!(
            open_with(&bob, &b64(&ann), &nonce, &ciphertext).as_deref(),
            Some("pay 10")
        );
    }

    #[test]
    fn the_tabs_key_is_kept_in_the_thread_local() {
        assert_eq!(public(), None);
        assert_eq!(seal("anything", "hi"), None);
        let me = generate();
        assert_eq!(public().as_deref(), Some(me.as_str()));
        let (nonce, ciphertext) = seal(&me, "note to self").unwrap();
        assert_eq!(
            open(&me, &nonce, &ciphertext).as_deref(),
            Some("note to self")
        );
        // A new identity can't open what the old one was sent.
        let next = generate();
        assert_ne!(next, me);
        assert_eq!(open(&me, &nonce, &ciphertext), None);
    }

    #[test]
    fn safety_numbers_are_thirty_digits_and_follow_the_key() {
        let key = b64(&SecretKey::generate(&mut OsRng));
        let number = fingerprint(&key);
        assert_eq!(number.len(), 35);
        assert!(
            number
                .split(' ')
                .all(|group| group.len() == 5 && group.chars().all(|c| c.is_ascii_digit()))
        );
        assert_eq!(fingerprint(&key), number);
        assert_ne!(fingerprint(&b64(&SecretKey::generate(&mut OsRng))), number);
        // All-zero bytes: every group is 00000.
        assert_eq!(
            fingerprint(&format!("{}=", "A".repeat(43))),
            "00000 00000 00000 00000 00000 00000"
        );
        assert_eq!(fingerprint("short"), "unreadable key");
    }
}

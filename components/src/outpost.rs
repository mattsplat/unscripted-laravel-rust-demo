//! Outpost's HUD: joining, health, the kill feed, the scores and the bots' level.
//!
//! The game is Rust too (outpost/, drawn with WebGL), and talks to its own game server over its
//! own socket: that's where moves and hits are decided. It tells the page what happens with
//! `outpost-*` events, which the page passes on to this component, so `#[on(...)]` actions here
//! run in the browser, at the game's pace, with no server call. What the HUD asks of the game
//! (joining, the bots' level) goes back the same way, as `outpost:*` events the page hands to
//! `window.outpost`.

use serde::{Deserialize, Serialize};
use unscripted_ui::{Component, actions};

/// By gun number: its kill-feed icon.
const GUNS: [&str; 4] = ["rifle", "pistol", "sniper", "fiveseven"];

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Player {
    id: u32,
    name: String,
    team: usize,
    kills: u32,
    deaths: u32,
    alive: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Me {
    id: u32,
    team: usize,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Who {
    name: String,
    team: usize,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Kill {
    /// Its key in the feed.
    n: u64,
    killer: Who,
    victim: Who,
    gun: String,
    head: bool,
    /// The tick it leaves the feed at.
    until: u64,
}

#[derive(Serialize, Deserialize, Component)]
#[component(template = "templates/outpost.html")]
pub struct Outpost {
    pub name: String,
    problem: Option<String>,
    /// The game server's socket: connecting, open or closed.
    status: String,
    /// You, once in.
    me: Option<Me>,
    hp: i64,
    alive: bool,
    /// Seconds left to look around after spawning: unseen, unhittable, and not moving or shooting.
    shield: i64,
    /// The bots' level: 0 off, 1 easy, 2 normal, 3 hard. Anyone can change it; everyone sees.
    level: usize,
    /// Whether the game's paused (the mouse let go, with Esc): the time to change things.
    paused: bool,
    players: Vec<Player>,
    /// Each team's players, most kills first, and its kills.
    teams: [Vec<Player>; 2],
    score: [u32; 2],
    /// Recent kills, newest last.
    feed: Vec<Kill>,
    kills: u64,
    /// Whether Tab is held.
    scores: bool,
    /// Hits taken: each one restarts the red flash.
    hurts: u32,
    /// Seconds since the page started (`u-poll.1s`): kills leave the feed after 6.
    ticks: u64,
}

impl Default for Outpost {
    fn default() -> Self {
        Self {
            name: String::new(),
            problem: None,
            status: "connecting".into(),
            me: None,
            hp: 100,
            alive: true,
            shield: 0,
            level: 2,
            paused: true,
            players: Vec::new(),
            teams: [Vec::new(), Vec::new()],
            score: [0, 0],
            feed: Vec::new(),
            kills: 0,
            scores: false,
            hurts: 0,
            ticks: 0,
        }
    }
}

#[actions]
impl Outpost {
    /// The game may have said things (connected, the bots' level) before the HUD was listening.
    pub fn sync(&mut self) {
        unscripted_ui::dispatch("outpost:sync", ());
    }

    pub fn join(&mut self) {
        let name = self.name.trim().to_owned();
        if name.is_empty() {
            // The input stops at 16 letters, and the game server cuts any more.
            self.problem = Some("Pick a callsign.".into());
            return;
        }
        self.problem = None;
        unscripted_ui::dispatch("outpost:join", name);
    }

    pub fn bots(&mut self, level: usize) {
        unscripted_ui::dispatch("outpost:level", level);
    }

    /// Every second: kills leave the feed after six.
    pub fn tick(&mut self) {
        self.ticks += 1;
        let now = self.ticks;
        self.feed.retain(|kill| kill.until > now);
    }

    #[on("outpost-status")]
    pub fn connection(&mut self, json: String) {
        self.status = serde_json::from_str(&json).unwrap_or(json);
    }

    #[on("outpost-welcome")]
    pub fn welcomed(&mut self, json: String) {
        self.me = serde_json::from_str(&json).ok();
        (self.hp, self.alive) = (100, true);
    }

    #[on("outpost-roster")]
    pub fn roster(&mut self, json: String) {
        self.players = serde_json::from_str(&json).unwrap_or_default();
        self.score = [0, 0];
        self.teams = [Vec::new(), Vec::new()];
        for player in &self.players {
            if let Some(team) = self.teams.get_mut(player.team) {
                team.push(player.clone());
                self.score[player.team] += player.kills;
            }
        }
        for team in &mut self.teams {
            team.sort_by(|a, b| (b.kills, a.deaths).cmp(&(a.kills, b.deaths)));
        }
    }

    #[on("outpost-hp")]
    pub fn health(&mut self, health: Vec<f64>) {
        let hp = health.first().copied().unwrap_or(100.0) as i64;
        if hp < self.hp {
            self.hurts += 1;
        }
        self.hp = hp;
        self.alive = health.get(1).is_some_and(|alive| *alive != 0.0);
        self.shield = health.get(2).copied().unwrap_or(0.0) as i64;
    }

    #[on("outpost-kill")]
    pub fn killed(&mut self, json: String) {
        #[derive(Deserialize)]
        struct Said {
            killer: u32,
            victim: u32,
            head: bool,
            #[serde(default)]
            gun: usize,
        }
        let Ok(said) = serde_json::from_str::<Said>(&json) else {
            return;
        };
        let who = |id: u32| {
            self.players.iter().find(|p| p.id == id).map_or_else(
                || Who {
                    name: "?".into(),
                    team: 0,
                },
                |p| Who {
                    name: p.name.clone(),
                    team: p.team,
                },
            )
        };
        self.kills += 1;
        let kill = Kill {
            n: self.kills,
            killer: who(said.killer),
            victim: who(said.victim),
            gun: GUNS.get(said.gun).unwrap_or(&"rifle").to_string(),
            head: said.head,
            until: self.ticks + 6,
        };
        self.feed.push(kill);
        let extra = self.feed.len().saturating_sub(5);
        self.feed.drain(..extra);
    }

    #[on("outpost-scores")]
    pub fn tab(&mut self, held: Vec<f64>) {
        self.scores = held.first().is_some_and(|held| *held != 0.0);
    }

    #[on("outpost-level")]
    pub fn level_changed(&mut self, level: Vec<f64>) {
        self.level = level.first().copied().unwrap_or(2.0) as usize;
    }

    #[on("outpost-paused")]
    pub fn paused_changed(&mut self, paused: Vec<f64>) {
        self.paused = paused.first().is_some_and(|paused| *paused != 0.0);
    }
}

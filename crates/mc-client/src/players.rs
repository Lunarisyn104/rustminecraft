//! Player list (tab list) and scoreboard of one bot.
//!
//! Both are per bot: servers personalise them (per-player scoreboards,
//! hidden players), and they are small. The heavy part of a player entry,
//! the game profile (name + textures property with its signature, ~1 KiB)
//! and the chat session key, is interned process-wide, so 1000 bots seeing
//! the same 200 players keep 200 profiles, not 200 000.

use mc_protocol::players::{
    ChatSession, NumberFormat, ObjectiveUpdate, PlayerInfoEntry, Property, SetScore,
    TeamParameters, TeamUpdate,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// A game profile as announced in `player_info_update`.
#[derive(Debug, PartialEq, Eq)]
pub struct Profile {
    pub uuid: u128,
    pub name: Box<str>,
    pub properties: Box<[Property]>,
}

#[derive(Default)]
struct Pool {
    profiles: HashMap<u128, Weak<Profile>>,
    sessions: HashMap<u128, Weak<ChatSession>>,
}

fn pool() -> std::sync::MutexGuard<'static, Pool> {
    static POOL: OnceLock<Mutex<Pool>> = OnceLock::new();
    POOL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn intern_profile(uuid: u128, name: String, properties: Vec<Property>) -> Arc<Profile> {
    let p = Profile {
        uuid,
        name: name.into(),
        properties: properties.into(),
    };
    let mut pool = pool();
    if let Some(old) = pool.profiles.get(&uuid).and_then(Weak::upgrade) {
        if *old == p {
            return old;
        }
    }
    if pool.profiles.len() > 64 && pool.profiles.len().is_multiple_of(64) {
        pool.profiles.retain(|_, w| w.strong_count() > 0);
    }
    let a = Arc::new(p);
    pool.profiles.insert(uuid, Arc::downgrade(&a));
    a
}

fn intern_session(s: ChatSession) -> Arc<ChatSession> {
    let mut pool = pool();
    if let Some(old) = pool.sessions.get(&s.session_id).and_then(Weak::upgrade) {
        if *old == s {
            return old;
        }
    }
    if pool.sessions.len() > 64 && pool.sessions.len().is_multiple_of(64) {
        pool.sessions.retain(|_, w| w.strong_count() > 0);
    }
    let id = s.session_id;
    let a = Arc::new(s);
    pool.sessions.insert(id, Arc::downgrade(&a));
    a
}

/// One tab-list entry (vanilla `PlayerInfo`).
#[derive(Debug, Clone)]
pub struct PlayerInfo {
    pub profile: Arc<Profile>,
    pub game_mode: i32,
    pub listed: bool,
    /// Ping in ms.
    pub latency: i32,
    pub display_name: Option<Box<str>>,
    pub list_order: i32,
    pub show_hat: bool,
    pub chat_session: Option<Arc<ChatSession>>,
}

impl PlayerInfo {
    pub fn uuid(&self) -> u128 {
        self.profile.uuid
    }
    pub fn name(&self) -> &str {
        &self.profile.name
    }
}

/// The tab list: every player the server announced.
#[derive(Debug, Default)]
pub struct PlayerList {
    map: HashMap<u128, PlayerInfo>,
}

impl PlayerList {
    pub fn get(&self, uuid: u128) -> Option<&PlayerInfo> {
        self.map.get(&uuid)
    }
    pub fn by_name(&self, name: &str) -> Option<&PlayerInfo> {
        self.map.values().find(|p| &*p.profile.name == name)
    }
    pub fn iter(&self) -> impl Iterator<Item = &PlayerInfo> {
        self.map.values()
    }
    /// Entries shown in the tab list.
    pub fn listed(&self) -> impl Iterator<Item = &PlayerInfo> {
        self.map.values().filter(|p| p.listed)
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Apply one entry; returns `Some(true)` if it was added, `Some(false)`
    /// if an existing entry changed, `None` if the uuid is unknown (vanilla
    /// ignores updates for players it never got `add_player` for).
    pub(crate) fn apply(&mut self, e: PlayerInfoEntry) -> Option<bool> {
        let added = if let Some((name, props)) = e.add {
            let profile = intern_profile(e.uuid, name, props);
            self.map.insert(
                e.uuid,
                PlayerInfo {
                    profile,
                    game_mode: 0,
                    listed: false,
                    latency: 0,
                    display_name: None,
                    list_order: 0,
                    show_hat: true,
                    chat_session: None,
                },
            );
            true
        } else {
            false
        };
        let p = self.map.get_mut(&e.uuid)?;
        if let Some(c) = e.chat {
            p.chat_session = c.map(intern_session);
        }
        if let Some(g) = e.game_mode {
            p.game_mode = g;
        }
        if let Some(l) = e.listed {
            p.listed = l;
        }
        if let Some(l) = e.latency {
            p.latency = l;
        }
        if let Some(d) = e.display_name {
            p.display_name = d.map(Into::into);
        }
        if let Some(o) = e.list_order {
            p.list_order = o;
        }
        if let Some(h) = e.show_hat {
            p.show_hat = h;
        }
        Some(added)
    }

    pub(crate) fn remove(&mut self, uuid: u128) -> bool {
        self.map.remove(&uuid).is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.map = HashMap::new();
    }
}

// ---------------------------------------------------------------- scoreboard

/// A team (`set_player_team`).
#[derive(Debug, Clone, Default)]
pub struct Team {
    pub params: TeamParameters,
    /// Player names and entity UUID strings in the team.
    pub members: HashSet<String>,
}

/// A scoreboard objective (`set_objective`).
#[derive(Debug, Clone)]
pub struct Objective {
    pub display_name: String,
    /// 0 integer, 1 hearts.
    pub render_type: i32,
    pub number_format: Option<NumberFormat>,
}

/// One score (`set_score`).
#[derive(Debug, Clone)]
pub struct Score {
    pub value: i32,
    pub display: Option<String>,
    pub number_format: Option<NumberFormat>,
}

/// Teams, objectives, scores and display slots as the server sent them.
#[derive(Debug, Default)]
pub struct Scoreboard {
    teams: HashMap<String, Team>,
    team_of: HashMap<String, String>,
    objectives: HashMap<String, Objective>,
    /// objective -> owner -> score.
    scores: HashMap<String, HashMap<String, Score>>,
    /// Display slot id (0 list, 1 sidebar, 2 below name, 3.. team sidebars)
    /// -> objective.
    display: HashMap<i32, String>,
}

impl Scoreboard {
    pub fn team(&self, name: &str) -> Option<&Team> {
        self.teams.get(name)
    }
    pub fn teams(&self) -> impl Iterator<Item = (&str, &Team)> {
        self.teams.iter().map(|(k, v)| (k.as_str(), v))
    }
    /// Team name of a player name / entity UUID string.
    pub fn team_of(&self, member: &str) -> Option<&str> {
        self.team_of.get(member).map(String::as_str)
    }
    pub fn objective(&self, name: &str) -> Option<&Objective> {
        self.objectives.get(name)
    }
    pub fn objectives(&self) -> impl Iterator<Item = (&str, &Objective)> {
        self.objectives.iter().map(|(k, v)| (k.as_str(), v))
    }
    pub fn score(&self, owner: &str, objective: &str) -> Option<&Score> {
        self.scores.get(objective)?.get(owner)
    }
    /// Every score of an objective: `(owner, score)`.
    pub fn scores(&self, objective: &str) -> impl Iterator<Item = (&str, &Score)> {
        self.scores
            .get(objective)
            .into_iter()
            .flat_map(|m| m.iter().map(|(k, v)| (k.as_str(), v)))
    }
    /// Objective shown in a display slot (1 = sidebar).
    pub fn displayed(&self, slot: i32) -> Option<&str> {
        self.display.get(&slot).map(String::as_str)
    }

    pub(crate) fn team_update(&mut self, name: String, u: TeamUpdate) {
        match u {
            TeamUpdate::Create(params, players) => {
                let t = self.teams.entry(name.clone()).or_default();
                t.params = params;
                for p in players {
                    self.join(&name, p);
                }
            }
            TeamUpdate::Remove => {
                if let Some(t) = self.teams.remove(&name) {
                    for m in t.members {
                        self.team_of.remove(&m);
                    }
                }
            }
            TeamUpdate::Change(params) => {
                if let Some(t) = self.teams.get_mut(&name) {
                    t.params = params;
                }
            }
            TeamUpdate::AddPlayers(players) => {
                if self.teams.contains_key(&name) {
                    for p in players {
                        self.join(&name, p);
                    }
                }
            }
            TeamUpdate::RemovePlayers(players) => {
                if let Some(t) = self.teams.get_mut(&name) {
                    for p in players {
                        t.members.remove(&p);
                        if self.team_of.get(&p) == Some(&name) {
                            self.team_of.remove(&p);
                        }
                    }
                }
            }
        }
    }

    fn join(&mut self, team: &str, player: String) {
        if let Some(old) = self.team_of.insert(player.clone(), team.to_owned()) {
            if let Some(t) = self.teams.get_mut(&old) {
                t.members.remove(&player);
            }
        }
        if let Some(t) = self.teams.get_mut(team) {
            t.members.insert(player);
        }
    }

    pub(crate) fn objective_update(&mut self, name: String, u: ObjectiveUpdate) {
        match u {
            ObjectiveUpdate::Set {
                display_name,
                render_type,
                number_format,
            } => {
                self.objectives.insert(
                    name,
                    Objective {
                        display_name,
                        render_type,
                        number_format,
                    },
                );
            }
            ObjectiveUpdate::Remove => {
                self.objectives.remove(&name);
                self.scores.remove(&name);
                self.display.retain(|_, o| *o != name);
            }
        }
    }

    pub(crate) fn set_score(&mut self, s: SetScore) {
        self.scores.entry(s.objective).or_default().insert(
            s.owner,
            Score {
                value: s.value,
                display: s.display,
                number_format: s.number_format,
            },
        );
    }

    pub(crate) fn reset_score(&mut self, owner: &str, objective: Option<&str>) {
        match objective {
            Some(o) => {
                if let Some(m) = self.scores.get_mut(o) {
                    m.remove(owner);
                }
            }
            None => {
                for m in self.scores.values_mut() {
                    m.remove(owner);
                }
            }
        }
    }

    pub(crate) fn set_display(&mut self, slot: i32, objective: String) {
        if objective.is_empty() {
            self.display.remove(&slot);
        } else {
            self.display.insert(slot, objective);
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_interned() {
        let mut a = PlayerList::default();
        let mut b = PlayerList::default();
        let e = PlayerInfoEntry {
            uuid: 77,
            add: Some(("Steve".into(), vec![])),
            listed: Some(true),
            ..Default::default()
        };
        assert_eq!(a.apply(e.clone()), Some(true));
        assert_eq!(b.apply(e), Some(true));
        assert!(Arc::ptr_eq(
            &a.get(77).unwrap().profile,
            &b.get(77).unwrap().profile
        ));
        let upd = PlayerInfoEntry {
            uuid: 77,
            latency: Some(42),
            ..Default::default()
        };
        assert_eq!(a.apply(upd), Some(false));
        assert_eq!(a.by_name("Steve").unwrap().latency, 42);
        assert_eq!(
            a.apply(PlayerInfoEntry {
                uuid: 5,
                ..Default::default()
            }),
            None
        );
    }

    #[test]
    fn teams_and_scores() {
        let mut s = Scoreboard::default();
        s.team_update(
            "red".into(),
            TeamUpdate::Create(TeamParameters::default(), vec!["A".into()]),
        );
        s.team_update(
            "blue".into(),
            TeamUpdate::Create(TeamParameters::default(), vec![]),
        );
        s.team_update("blue".into(), TeamUpdate::AddPlayers(vec!["A".into()]));
        assert_eq!(s.team_of("A"), Some("blue"));
        assert!(s.team("red").unwrap().members.is_empty());
        s.objective_update(
            "kills".into(),
            ObjectiveUpdate::Set {
                display_name: "Kills".into(),
                render_type: 0,
                number_format: None,
            },
        );
        s.set_display(1, "kills".into());
        s.set_score(SetScore {
            owner: "A".into(),
            objective: "kills".into(),
            value: 3,
            display: None,
            number_format: None,
        });
        assert_eq!(s.score("A", "kills").unwrap().value, 3);
        s.reset_score("A", None);
        assert!(s.score("A", "kills").is_none());
        s.objective_update("kills".into(), ObjectiveUpdate::Remove);
        assert_eq!(s.displayed(1), None);
    }
}

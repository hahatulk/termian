use crate::{
    listing::SortOrder,
    vault::{Group, Host, Vault},
};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Card {
    pub favorite: bool,
    pub environment: String,
    pub cpu: String,
    pub ram: String,
    pub disk: String,
    pub country: String,
    pub hide_flag: bool,
    pub manual_country: bool,
    pub icon: String,
    pub image: String,
    pub tmux: bool,
    pub gateway_missing: bool,
    pub projects: Vec<(String, String)>,
}

impl Card {
    pub fn empty(&self) -> bool {
        self == &Self::default()
    }
    pub fn flag(&self, auto: impl FnOnce() -> Option<u8>) -> Option<u8> {
        if self.hide_flag {
            return None;
        }
        if self.country.trim().is_empty() && !self.manual_country {
            return auto();
        }
        include_str!("../assets/country/flags.tsv")
            .lines()
            .position(|l| l.split('\t').any(|v| v.eq_ignore_ascii_case(self.country.trim())))
            .and_then(|i| u8::try_from(i).ok())
    }
    pub fn hardware(&self) -> String {
        [(&self.cpu, "cores"), (&self.ram, "GiB RAM"), (&self.disk, "GiB disk")]
            .into_iter()
            .filter(|(v, _)| !v.is_empty())
            .map(|(v, label)| format!("{v} {label}"))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

pub fn sort_hosts(hosts: &mut [&Host], order: SortOrder) {
    match order {
        SortOrder::Cpu | SortOrder::Ram | SortOrder::Disk => hosts.sort_by_cached_key(|h| {
            let c = &h.settings.card;
            let value = match order {
                SortOrder::Cpu => &c.cpu,
                SortOrder::Ram => &c.ram,
                _ => &c.disk,
            };
            std::cmp::Reverse(value.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.).map(f64::to_bits))
        }),
        SortOrder::Address => {
            hosts.sort_by_cached_key(|h| (h.address.parse::<std::net::IpAddr>().ok(), h.address.to_lowercase(), h.port))
        }
        _ => {}
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Node {
    Host(u64),
    Folder(u64),
}

impl Node {
    pub fn parent(self, v: &Vault) -> Option<u64> {
        match self {
            Self::Host(id) => v.host(id)?.group,
            Self::Folder(id) => v.group(id)?.parent,
        }
    }
    pub fn place(self, v: &mut Vault, parent: Option<u64>, target: Option<u64>) -> bool {
        if parent.is_some_and(|g| v.group(g).is_none()) {
            return false;
        }
        match self {
            Self::Host(id) => {
                let Some(i) = v.hosts.iter().position(|h| h.id == id) else { return false };
                v.hosts[i].group = parent;
                if let Some(j) = v.hosts.iter().position(|h| Some(h.id) == target && h.group == parent) {
                    let h = v.hosts.remove(i);
                    v.hosts.insert(j, h);
                }
            }
            Self::Folder(id) => {
                if parent.is_some_and(|g| v.subtree(id).contains(&g)) {
                    return false;
                }
                let Some(i) = v.groups.iter().position(|g| g.id == id) else { return false };
                v.groups[i].parent = parent;
                if let Some(j) = v.groups.iter().position(|g| Some(g.id) == target && g.parent == parent) {
                    let g = v.groups.remove(i);
                    v.groups.insert(j, g);
                }
            }
        }
        true
    }
}

impl Vault {
    pub fn delete_tree(&mut self, root: u64) {
        let groups = self.subtree(root);
        let ids = self
            .hosts
            .iter()
            .filter(|h| h.group.is_some_and(|g| groups.contains(&g)))
            .map(|h| h.id)
            .collect::<Vec<_>>();
        for id in ids {
            self.remove_host(id);
        }
        for g in groups.into_iter().rev() {
            self.remove_group(g);
        }
    }
}

#[derive(Clone, PartialEq)]
struct Tree {
    hosts: Vec<Host>,
    groups: Vec<Group>,
    rules: Vec<crate::vault::ForwardingRule>,
    snippets: Vec<crate::vault::Snippet>,
    portable: std::collections::BTreeMap<String, serde_json::Value>,
    foreign: serde_json::Value,
    sort: SortOrder,
}
impl Tree {
    fn read(v: &Vault) -> Self {
        Self {
            hosts: v.hosts.clone(),
            groups: v.groups.clone(),
            rules: v.rules.clone(),
            snippets: v.snippets.clone(),
            portable: v.portable.clone(),
            foreign: v.foreign.clone(),
            sort: v.listing.get("hosts").copied().unwrap_or_default().sort,
        }
    }
    fn restore(self, v: &mut Vault) {
        v.hosts = self.hosts;
        v.groups = self.groups;
        v.rules = self.rules;
        v.snippets = self.snippets;
        v.portable = self.portable;
        v.foreign = self.foreign;
        if let Some(l) = v.listing.get_mut("hosts") {
            l.sort = self.sort
        }
    }
}

#[derive(Clone, PartialEq)]
struct Item {
    label: String,
    tags: Vec<String>,
    environment: String,
    favorite: bool,
    parent: Option<u64>,
    index: usize,
    sort: SortOrder,
}
impl Item {
    fn read(v: &Vault, node: Node) -> Option<Self> {
        let sort = v.listing.get("hosts").copied().unwrap_or_default().sort;
        match node {
            Node::Host(id) => {
                let (index, h) = v.hosts.iter().enumerate().find(|(_, h)| h.id == id)?;
                Some(Self {
                    index,
                    label: h.label.clone(),
                    tags: h.tags.clone(),
                    environment: h.settings.card.environment.clone(),
                    favorite: h.settings.card.favorite,
                    parent: h.group,
                    sort,
                })
            }
            Node::Folder(id) => {
                let (index, g) = v.groups.iter().enumerate().find(|(_, g)| g.id == id)?;
                Some(Self {
                    index,
                    label: g.label.clone(),
                    tags: Vec::new(),
                    environment: String::new(),
                    favorite: false,
                    parent: g.parent,
                    sort,
                })
            }
        }
    }
    fn restore(self, v: &mut Vault, node: Node, from: usize) -> bool {
        if self.parent.is_some_and(|id| v.group(id).is_none()) {
            return false;
        }
        match node {
            Node::Host(_) if self.index < v.hosts.len() => {
                let mut h = v.hosts.remove(from);
                h.label = self.label;
                h.group = self.parent;
                h.tags = self.tags;
                h.settings.card.environment = self.environment;
                h.settings.card.favorite = self.favorite;
                v.hosts.insert(self.index, h);
            }
            Node::Folder(id)
                if self.index < v.groups.len() && !self.parent.is_some_and(|p| v.subtree(id).contains(&p)) =>
            {
                let mut g = v.groups.remove(from);
                g.label = self.label;
                g.parent = self.parent;
                v.groups.insert(self.index, g);
            }
            _ => return false,
        }
        if let Some(l) = v.listing.get_mut("hosts") {
            l.sort = self.sort
        }
        true
    }
}
enum Step {
    Delete(Box<Tree>, Box<Tree>),
    Change { node: Node, before: Item, after: Item, typing: bool },
}
#[derive(Default)]
pub struct Undo {
    steps: Vec<(Instant, Step)>,
}
impl Undo {
    pub fn expire(&mut self) -> Option<Duration> {
        let limit = Duration::from_secs(12);
        self.steps.retain(|(at, _)| at.elapsed() < limit);
        self.steps.first().map(|(at, _)| limit.saturating_sub(at.elapsed()))
    }
    fn push(&mut self, step: Step) {
        self.expire();
        if self.steps.len() >= 12 {
            self.steps.remove(0);
        }
        self.steps.push((Instant::now(), step));
    }
    pub fn remove(&mut self, v: &mut Vault, delete: impl FnOnce(&mut Vault)) {
        let before = Tree::read(v);
        delete(v);
        let after = Tree::read(v);
        if before != after {
            self.push(Step::Delete(Box::new(before), Box::new(after)))
        }
    }
    pub fn change(&mut self, v: &mut Vault, node: Node, typing: bool, change: impl FnOnce(&mut Vault)) {
        let before = Item::read(v, node);
        change(v);
        let (Some(before), Some(after)) = (before, Item::read(v, node)) else { return };
        if before == after {
            return;
        }
        self.expire();
        let rename = typing
            && before.label != after.label
            && before.parent == after.parent
            && before.tags == after.tags
            && before.environment == after.environment;
        if let Some((at, Step::Change { node: n, after: last, typing: true, .. })) = self.steps.last_mut() {
            if rename && *n == node && *last == before {
                *at = Instant::now();
                *last = after;
                return;
            }
        }
        self.push(Step::Change { node, before, after, typing: rename });
    }
    pub fn restore(&mut self, v: &mut Vault) -> bool {
        self.expire();
        let Some((_, step)) = self.steps.pop() else { return false };
        match step {
            Step::Delete(before, after) if *after == Tree::read(v) => {
                before.restore(v);
                true
            }
            Step::Change { node, before, after, .. } if Item::read(v, node).as_ref() == Some(&after) => {
                before.restore(v, node, after.index)
            }
            _ => {
                self.steps.clear();
                false
            }
        }
    }
}

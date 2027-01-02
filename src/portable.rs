//! The native vault as a portable snapshot (`termius-portable-snapshot` v1,
//! see legacy/src/self-cloud-adapter.cjs) and back, for own-cloud sync.
//!
//! Records keep the JSON they last arrived with (`Vault::portable`), and the
//! fields this client models are laid over it, so settings it does not know
//! (env variables, host chains, certificates, …) survive a round trip.
//! Collections it does not model at all live in `Vault::foreign`.
//!
//! A host's credentials are stored the Termius way: the host points to an
//! SSH config, which points to an identity — a Keychain identity, or a hidden
//! (`is_visible: false`) one holding the host's own username and password.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Map, Value};

use crate::sync::{empty_snapshot, map_ids, Device, Ids, KINDS};
use crate::vault::{EnvVar, ForwardingRule, Group, Host, HostSettings, Identity, RuleKind, Snippet, SnippetPackage, SshKey, Vault};

/// Collections kept as they are.
const FOREIGN: [&str; 3] = ["telnetConfigs", "proxies", "workspaceTemplates"];

fn key(kind: &str, id: u64) -> String {
    format!("{kind}|{id}")
}

/// The record's stored JSON (or an empty object) with `fields` laid over it.
fn overlay(vault: &Vault, stored: &str, fields: Value) -> Value {
    let mut out = vault.portable.get(stored).cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
    for (name, value) in fields.as_object().into_iter().flatten() {
        out[name] = value.clone();
    }
    out
}

fn reference(id: Option<u64>) -> Value {
    id.map_or(Value::Null, |id| json!({"local_id": id}))
}

fn text(value: &Value, field: &str) -> String {
    value.get(field).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn optional(value: &Value, field: &str) -> Option<String> {
    value.get(field).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn id_of(value: &Value, field: &str) -> Option<Value> {
    value.get(field).and_then(|v| v.get("local_id")).filter(|v| !v.is_null()).cloned()
}

/// Legacy host settings from a host and its SSH config; the startup snippet is
/// linked by the caller.
fn host_settings(host: &Value, config: &Value) -> Result<HostSettings, String> {
    let route = config.get("termian_ssh_route")
        .map(|route| serde_json::from_value(route.clone()).map_err(|_| "Invalid SSH route in the Vault snapshot."))
        .transpose()?.unwrap_or_default();
    Ok(HostSettings {
        vpn: serde_json::from_value(host["termian_vpn"].clone()).map_err(|_| "Invalid VPN reference in the Vault snapshot.")?,
        card: host.get("termian_card").filter(|c| !c.is_null()).map(|c| serde_json::from_value(c.clone()).map_err(|_| "Invalid server card.")).transpose()?.unwrap_or_default(),
        gateway: None,
        desktop: config.get("termian_desktop")
            .map(|value| serde_json::from_value(value.clone()).map_err(|_| "Invalid desktop settings in the Vault snapshot."))
            .transpose()?,
        ctrl_h_backspace: host.get("backspace").and_then(Value::as_str).is_some_and(|b| b != "default"),
        agent_forwarding: config.get("agent_forwarding").and_then(Value::as_bool).unwrap_or(false),
        charset: optional(config, "charset").filter(|c| !c.eq_ignore_ascii_case("UTF-8")),
        env: config
            .get("env_variables")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| Some(EnvVar { name: v.get("name")?.as_str()?.to_owned(), value: v.get("value").and_then(Value::as_str).unwrap_or_default().to_owned() }))
            .filter(|v| !v.name.is_empty())
            .collect(),
        startup_snippet: None,
        startup_command: optional(config, "startup_command"),
        color_scheme: config.get("color_scheme").filter(|c| !c.is_null()).cloned(),
        route,
    })
}

fn rule_type(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Local => "Local Rule",
        RuleKind::Remote => "Remote Rule",
        RuleKind::Dynamic => "Dynamic Rule",
    }
}

/// Ids of the SSH config and hidden identity behind a host, kept with the host.
struct HostLinks {
    config: u64,
    identity: u64,
}

fn host_links(vault: &Vault, host: u64, new_id: &mut impl FnMut() -> u64) -> HostLinks {
    let mut stored = |name: &str| {
        vault.portable.get(&key(name, host)).and_then(|v| v.get("local_id")).and_then(Value::as_u64).unwrap_or_else(&mut *new_id)
    };
    HostLinks { config: stored("sshConfigs-of-host"), identity: stored("identities-of-host") }
}

fn bind_records<'a>(
    records: &mut Vec<Value>,
    owners: impl Iterator<Item = &'a mut Value>,
    new_id: &mut impl FnMut() -> u64,
    set_reference: impl Fn(&mut Value, &Value),
) {
    let mut by_id = HashMap::new();
    for (index, record) in records.iter().enumerate() {
        by_id.entry(record["local_id"].clone()).or_insert_with(Vec::new).push(index);
    }
    let existing = records.len();
    let mut bindings = Vec::new();
    for record in owners {
        let entries = by_id.entry(record["local_id"].clone()).or_default();
        let entry = entries.iter().copied().find(|&i| records[i] == *record).unwrap_or_else(|| {
            let i = records.len();
            records.push(record.clone());
            entries.push(i);
            i
        });
        bindings.push((record, entry));
    }
    for record in &mut records[existing..] {
        if by_id[&record["local_id"]].len() > 1 {
            record["local_id"] = json!(new_id());
        }
    }
    for (record, entry) in bindings {
        set_reference(record, &records[entry]["local_id"]);
    }
}

/// The key's certificate list: the imported first entry with the current text, or none.
fn certificates(vault: &Vault, k: &SshKey) -> Value {
    let Some(certificate) = &k.certificate else { return json!([]) };
    let mut first = vault.portable.get(&key("sshKeys", k.id)).map(|raw| raw["certificates"][0].clone()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    first["certificate"] = json!(certificate);
    json!([first])
}

/// The vault as a portable snapshot with native ids as `local_id`.
pub fn export(vault: &Vault, now: &str) -> Value {
    let mut out = empty_snapshot(now);
    // Ids for configs and hidden identities that have none yet: above every native id.
    let mut next = vault.next_id() + 1_000_000;
    let reserved: HashSet<_> = vault.portable.iter().filter_map(|(name, record)| match name.split_once('|')?.0 {
        "sshConfigs-of-host" | "sshConfigs-of-group" | "identities-of-host" => record["local_id"].as_u64(),
        "groups" => record["ssh_config"]["local_id"].as_u64(),
        _ => None,
    }).collect();
    let mut new_id = || loop {
        next += 1;
        if !reserved.contains(&next) { break next; }
    };

    out["sshKeys"] = vault
        .keys
        .iter()
        .filter(|k| k.private_key.is_some() || vault.portable.contains_key(&key("sshKeys", k.id)))
        .map(|k| {
            overlay(vault, &key("sshKeys", k.id), json!({
                "local_id": k.id,
                "label": k.label,
                "private_key": k.private_key.clone().unwrap_or_default(),
                "public_key": k.public_key.clone().unwrap_or_default(),
                "passphrase": k.passphrase.clone().unwrap_or_default(),
                "certificates": certificates(vault, k),
            }))
        })
        .collect();
    let exported_key = |id: Option<u64>| id.filter(|id| out["sshKeys"].as_array().is_some_and(|keys| keys.iter().any(|k| k["local_id"] == *id)));

    let mut identities: Vec<Value> = vault
        .identities
        .iter()
        .map(|i| {
            let mut record = overlay(vault, &key("identities", i.id), json!({
                "local_id": i.id,
                "label": i.label,
                "username": Some(i.username.clone()).filter(|u| !u.is_empty()),
                "password": i.password,
                "ssh_key": reference(exported_key(i.key)),
                "is_visible": true,
            }));
            if !i.is_ssh() {
                record["termian_identity"] = json!(i.kind);
            } else if let Some(fields) = record.as_object_mut() {
                fields.remove("termian_identity");
            }
            record
        })
        .collect();

    let mut hosts = Vec::new();
    for host in &vault.hosts {
        let links = host_links(vault, host.id, &mut new_id);
        // The host's own credentials ride in a hidden identity, as Termius stores them.
        let own = host.username.is_some() || host.password.is_some() || host.key.is_some();
        let identity = match host.identity {
            Some(id) => reference(Some(id)),
            None if own => overlay(vault, &key("identities-of-host", host.id), json!({
                "local_id": links.identity,
                "label": "",
                "username": host.username,
                "password": host.password,
                "ssh_key": reference(exported_key(host.key)),
                "is_visible": false,
            })),
            None => Value::Null,
        };
        let settings = &host.settings;
        let mut config = overlay(vault, &key("sshConfigs-of-host", host.id), json!({
            "local_id": links.config,
            "port": host.port.unwrap_or(22),
            "identity": identity,
            "agent_forwarding": settings.agent_forwarding,
            "charset": settings.charset,
            "env_variables": settings.env.iter().map(|v| json!({"name": v.name, "value": v.value})).collect::<Vec<_>>(),
            "startup_snippet": reference(settings.startup_snippet.filter(|id| vault.snippets.iter().any(|s| s.id == *id))),
            "color_scheme": settings.color_scheme,
        }));
        if let Some(command) = &settings.startup_command {
            config["startup_command"] = json!(command);
        } else if let Some(fields) = config.as_object_mut() {
            fields.remove("startup_command");
        }
        if let Some(desktop) = &settings.desktop {
            config["termian_desktop"] = json!(desktop);
            config["port"] = json!(host.port);
        } else if let Some(fields) = config.as_object_mut() {
            fields.remove("termian_desktop");
        }
        if !settings.route.is_default() {
            config["termian_ssh_route"] = json!(settings.route);
        } else if let Some(fields) = config.as_object_mut() {
            fields.remove("termian_ssh_route");
        }
        let mut record = overlay(vault, &key("hosts", host.id), json!({
            "local_id": host.id,
            "label": host.label,
            "address": host.address,
            "os_name": host.os.clone().unwrap_or_default(),
            "tags": host.tags,
            "group": reference(host.group),
            "termian_card": (!settings.card.empty()).then_some(&settings.card),
            "termian_jump": reference(settings.gateway),
            // Ctrl+H keeps the value it arrived with ("legacy" when set here).
            "backspace": if host.settings.ctrl_h_backspace {
                vault.portable.get(&key("hosts", host.id)).and_then(|h| h.get("backspace")).and_then(Value::as_str).filter(|b| *b != "default").unwrap_or("legacy")
            } else {
                "default"
            },
            "ssh_config": config,
        }));
        if let Some(vpn) = settings.vpn {
            record["termian_vpn"] = json!(vpn);
        } else if let Some(fields) = record.as_object_mut() {
            fields.remove("termian_vpn");
        }
        hosts.push(record);
    }
    let mut groups: Vec<_> = vault.groups.iter().map(|group| {
        let group_name = key("groups", group.id);
        let stored = vault.portable.get(&group_name).and_then(|raw| raw.get("ssh_config"));
        let config = if let Some(record) = vault.portable.get(&key("sshConfigs-of-group", group.id)) {
            let mut record = record.clone();
            if let Some(id) = stored.and_then(|config| config.get("local_id")) {
                record["local_id"] = id.clone();
            }
            record
        } else {
            stored.cloned().unwrap_or(Value::Null)
        };
        overlay(vault, &group_name, json!({
            "local_id": group.id,
            "label": group.label,
            "parent_group": reference(group.parent),
            "ssh_config": config,
        }))
    }).collect();
    let mut configs = Vec::new();
    let set_id = |record: &mut Value, id: &Value| record["local_id"] = id.clone();
    let group_configs = groups.iter_mut().zip(&vault.groups)
        .filter(|(_, group)| vault.portable.contains_key(&key("sshConfigs-of-group", group.id)))
        .map(|(group, _)| &mut group["ssh_config"]);
    bind_records(&mut configs, group_configs, &mut new_id, set_id);
    let hidden = hosts.iter_mut().map(|host| &mut host["ssh_config"]["identity"]).filter(|identity| identity["is_visible"] == false);
    bind_records(&mut identities, hidden, &mut new_id, |identity, id| *identity = json!({"local_id": id}));
    bind_records(&mut configs, hosts.iter_mut().map(|host| &mut host["ssh_config"]), &mut new_id, set_id);
    out["groups"] = Value::Array(groups);
    out["identities"] = Value::Array(identities);
    out["sshConfigs"] = Value::Array(configs);
    out["hosts"] = Value::Array(hosts);
    out["snippetPackages"] = vault
        .packages
        .iter()
        .map(|p| overlay(vault, &key("snippetPackages", p.id), json!({"local_id": p.id, "label": p.label})))
        .collect();
    out["snippets"] = vault
        .snippets
        .iter()
        .map(|s| {
            let package = s.package.filter(|p| vault.package(*p).is_some());
            let targets: Vec<Value> = s.targets.iter().filter(|h| vault.host(**h).is_some()).map(|h| json!({"local_id": h})).collect();
            overlay(vault, &key("snippets", s.id), json!({
                "local_id": s.id,
                "label": s.label,
                "script": s.script,
                "package": reference(package),
                "targetHosts": if targets.is_empty() { Value::Null } else { Value::Array(targets) },
            }))
        })
        .collect();
    out["portForwardingRules"] = vault
        .rules
        .iter()
        .filter(|r| r.host.is_some())
        .map(|r| {
            overlay(vault, &key("portForwardingRules", r.id), json!({
                "local_id": r.id,
                "label": r.label,
                "pf_type": rule_type(r.kind),
                "host": reference(r.host),
                "bound_address": r.bind_address,
                "local_port": r.port.unwrap_or(0),
                "hostname": r.destination,
                "remote_port": r.destination_port.unwrap_or(0),
            }))
        })
        .collect();
    for name in FOREIGN {
        out[name] = vault.foreign.get(name).cloned().filter(Value::is_array).unwrap_or_else(|| json!([]));
    }
    out["settings"] = crate::log_backup::export_settings(vault);
    out
}

/// Replaces the portable part of the vault with a (validated, sync-form)
/// snapshot. Returns the `[snapshot id, new id]` pairs the merge needs.
pub fn import(vault: &mut Vault, snapshot: &Value, matched: &Ids) -> Result<Value, String> {
    let list = |name: &str| snapshot.get(name).and_then(Value::as_array).cloned().unwrap_or_default();
    let token = |id: &Value| id.to_string();
    let reused: BTreeMap<_, _> = matched.iter().flat_map(|(kind, entries)| {
        entries.iter().filter_map(move |(local, remote)| {
            Some(((kind.as_str(), token(remote)), local.strip_prefix("number:")?.parse::<u64>().ok()?))
        })
    }).collect();
    let mut next = vault.history.iter().filter_map(|e| e.host)
        .chain(vault.shell_history.iter().filter_map(|e| e.host))
        .chain(vault.foreign["workspaceTemplates"].as_array().into_iter().flatten().filter_map(|v| v["local_id"].as_u64()))
        .chain(reused.values().copied())
        .max().unwrap_or(0).max(vault.next_id());
    let mut new_id = move || {
        next += 1;
        next
    };
    let mut pairs: BTreeMap<&str, Vec<Value>> = KINDS.iter().map(|k| (*k, Vec::new())).collect();
    let mut ids: BTreeMap<(&str, String), u64> = BTreeMap::new();
    let mut portable = BTreeMap::new();
    let mut assign = |kind: &'static str, record: &Value, pairs: &mut BTreeMap<&str, Vec<Value>>, ids: &mut BTreeMap<(&str, String), u64>| -> u64 {
        let old = record.get("local_id").cloned().unwrap_or(Value::Null);
        let old_token = token(&old);
        let id = reused.get(&(kind, old_token.clone())).copied().unwrap_or_else(&mut new_id);
        ids.insert((kind, old_token), id);
        pairs.get_mut(kind).expect("known kind").push(json!([old, id]));
        id
    };
    let find = |ids: &BTreeMap<(&str, String), u64>, kind: &'static str, record: &Value, field: &str| -> Option<u64> {
        id_of(record, field).and_then(|id| ids.get(&(kind, token(&id))).copied())
    };

    let mut keys = Vec::new();
    for raw in list("sshKeys") {
        let id = assign("sshKeys", &raw, &mut pairs, &mut ids);
        let public_key = optional(&raw, "public_key");
        keys.push(SshKey {
            id,
            label: text(&raw, "label"),
            kind: crate::vault::key_kind(public_key.as_deref().unwrap_or("")),
            private_key: optional(&raw, "private_key"),
            public_key,
            passphrase: optional(&raw, "passphrase"),
            certificate: raw["certificates"][0]["certificate"].as_str().filter(|c| !c.is_empty()).map(str::to_owned),
        });
        portable.insert(key("sshKeys", id), raw);
    }
    let identities_raw = list("identities");
    let mut identities = Vec::new();
    let mut hidden: BTreeMap<String, Value> = BTreeMap::new();
    for raw in &identities_raw {
        let id = assign("identities", raw, &mut pairs, &mut ids);
        // Hidden identities are a host's own credentials; they are folded into the host.
        if raw.get("is_visible") == Some(&Value::Bool(false)) {
            hidden.insert(token(&raw["local_id"]), raw.clone());
            continue;
        }
        let password = optional(raw, "password");
        let ssh_key = find(&ids, "sshKeys", raw, "ssh_key");
        let kind = raw.get("termian_identity")
            .map(|value| serde_json::from_value(value.clone()).map_err(|_| "Invalid identity type in the Vault snapshot."))
            .transpose()?.unwrap_or_default();
        identities.push(Identity {
            kind,
            id,
            label: text(raw, "label"),
            username: text(raw, "username"),
            has_password: password.is_some(),
            has_key: ssh_key.is_some(),
            password,
            key: ssh_key,
        });
        portable.insert(key("identities", id), raw.clone());
    }
    let configs: BTreeMap<String, Value> = list("sshConfigs").into_iter().map(|c| (token(&c["local_id"]), c)).collect();
    for raw in list("sshConfigs") {
        assign("sshConfigs", &raw, &mut pairs, &mut ids);
    }

    let mut groups_raw = list("groups");
    // Parents first, so a child's parent already has its new id.
    let depth = |g: &Value| {
        let mut depth = 0;
        let mut current = id_of(g, "parent_group");
        while let Some(parent) = current {
            depth += 1;
            current = groups_raw.iter().find(|x| x["local_id"] == parent).and_then(|x| id_of(x, "parent_group"));
            if depth > groups_raw.len() {
                break;
            }
        }
        depth
    };
    let mut order: Vec<(usize, Value)> = groups_raw.iter().map(|g| (depth(g), g.clone())).collect();
    order.sort_by_key(|(d, _)| *d);
    groups_raw = order.into_iter().map(|(_, g)| g).collect();
    let mut groups = Vec::new();
    for raw in &groups_raw {
        let id = assign("groups", raw, &mut pairs, &mut ids);
        groups.push(Group { id, label: text(raw, "label"), parent: find(&ids, "groups", raw, "parent_group") });
        if let Some(config) = id_of(raw, "ssh_config").and_then(|c| configs.get(&token(&c))) {
            portable.insert(key("sshConfigs-of-group", id), config.clone());
        }
        portable.insert(key("groups", id), raw.clone());
    }

    let mut hosts = Vec::new();
    let mut startup_snippets = Vec::new();
    for raw in list("hosts") {
        let id = assign("hosts", &raw, &mut pairs, &mut ids);
        let config = id_of(&raw, "ssh_config").and_then(|c| configs.get(&token(&c))).cloned();
        let settings = host_settings(&raw, config.as_ref().unwrap_or(&Value::Null))?;
        let identity_ref = config.as_ref().and_then(|c| id_of(c, "identity"));
        let own = identity_ref.as_ref().and_then(|i| hidden.get(&token(i)));
        let shared = identity_ref.as_ref().filter(|_| own.is_none()).and_then(|i| ids.get(&("identities", token(i))).copied());
        hosts.push(Host {
            id,
            label: text(&raw, "label"),
            address: text(&raw, "address"),
            os: optional(&raw, "os_name"),
            group: find(&ids, "groups", &raw, "group"),
            username: own.and_then(|i| optional(i, "username")),
            password: own.and_then(|i| optional(i, "password")),
            key: own.and_then(|i| find(&ids, "sshKeys", i, "ssh_key")),
            identity: shared,
            tags: raw.get("tags").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
            port: config.as_ref().and_then(|c| c.get("port")).and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 22 || settings.desktop.is_some()),
            settings,
        });
        // Snippets come later; the startup snippet is linked once they have ids.
        if let Some(snippet) = config.as_ref().and_then(|c| id_of(c, "startup_snippet")) {
            startup_snippets.push((hosts.len() - 1, snippet));
        }
        if let Some(config) = config {
            // The config and hidden identity keep their own ids so the next export matches.
            let config_id = ids.get(&("sshConfigs", token(&config["local_id"]))).copied().unwrap_or(0);
            let mut config = config.clone();
            config["local_id"] = json!(config_id);
            portable.insert(key("sshConfigs-of-host", id), config);
        }
        if let Some(own) = own {
            let identity_id = ids.get(&("identities", token(&own["local_id"]))).copied().unwrap_or(0);
            let mut own = own.clone();
            own["local_id"] = json!(identity_id);
            portable.insert(key("identities-of-host", id), own);
        }
        portable.insert(key("hosts", id), raw);
    }

    for host in &mut hosts {
        let raw = &portable[&key("hosts",host.id)];
        host.settings.gateway = find(&ids, "hosts", raw, "termian_jump");
        if !raw["termian_jump"].is_null() && host.settings.gateway.is_none() {
            host.settings.card.gateway_missing = true;
        }
    }
    let mut packages = Vec::new();
    for raw in list("snippetPackages") {
        let id = assign("snippetPackages", &raw, &mut pairs, &mut ids);
        packages.push(SnippetPackage { id, label: text(&raw, "label") });
        portable.insert(key("snippetPackages", id), raw);
    }
    let mut snippets = Vec::new();
    for raw in list("snippets") {
        let id = assign("snippets", &raw, &mut pairs, &mut ids);
        let targets = raw.get("targetHosts").and_then(Value::as_array).into_iter().flatten();
        snippets.push(Snippet {
            id,
            label: text(&raw, "label"),
            script: text(&raw, "script"),
            package: find(&ids, "snippetPackages", &raw, "package"),
            targets: targets.filter_map(|h| h.get("local_id")).filter_map(|h| ids.get(&("hosts", token(h))).copied()).collect(),
        });
        portable.insert(key("snippets", id), raw);
    }
    for (host, snippet) in startup_snippets {
        let settings = &mut hosts[host].settings;
        if settings.startup_command.is_none() {
            settings.startup_snippet = ids.get(&("snippets", token(&snippet))).copied();
        }
    }
    let mut rules = Vec::new();
    for raw in list("portForwardingRules") {
        let id = assign("portForwardingRules", &raw, &mut pairs, &mut ids);
        let kind = match raw.get("pf_type").and_then(Value::as_str) {
            Some("Remote Rule") => RuleKind::Remote,
            Some("Dynamic Rule") => RuleKind::Dynamic,
            _ => RuleKind::Local,
        };
        let port = |field: &str| raw.get(field).and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok());
        rules.push(ForwardingRule {
            id,
            label: text(&raw, "label"),
            kind,
            host: find(&ids, "hosts", &raw, "host"),
            bind_address: optional(&raw, "bound_address").unwrap_or_else(|| "127.0.0.1".into()),
            port: port("local_port"),
            destination: text(&raw, "hostname"),
            destination_port: port("remote_port"),
        });
        portable.insert(key("portForwardingRules", id), raw);
    }
    let templates = list("workspaceTemplates");
    for raw in &templates {
        assign("workspaceTemplates", raw, &mut pairs, &mut ids);
    }
    let mut foreign = json!({"settings": snapshot.get("settings").cloned().unwrap_or_else(|| json!({}))});
    let translate = |kind: &str, id: &Value| {
        ids.get(&(kind, token(id))).map_or_else(|| id.clone(), |id| json!(id))
    };
    for name in FOREIGN {
        let records = if name == "workspaceTemplates" {
            templates.iter().map(|record| map_ids(record, name, &mut |kind, id| translate(kind, id))).collect()
        } else {
            let records = list(name);
            for record in &records {
                pairs.get_mut(name).expect("known kind").push(json!([record["local_id"], record["local_id"]]));
            }
            records.iter().map(|record| map_ids(record, name, &mut |kind, id| translate(kind, id))).collect()
        };
        foreign[name] = Value::Array(records);
    }
    for raw in portable.values_mut() {
        *raw = map_ids(raw, "", &mut |kind, id| translate(kind, id));
    }

    crate::log_backup::apply_catalog(vault, &foreign["settings"]);
    vault.keys = keys;
    vault.identities = identities;
    vault.groups = groups;
    if let Some(highest) = vault.hosts.iter().map(|host| host.id).max() {
        vault.retired_host_id = vault.retired_host_id.max(highest);
    }
    vault.hosts = hosts;
    for slot in &mut vault.quick_actions {
        if let Some(id) = *slot {
            if !snippets.iter().any(|s| s.id == id && vault.snippets.iter().any(|old| old.id == id && old.script == s.script)) {
                *slot = None;
            }
        }
    }

    vault.snippets = snippets;
    vault.packages = packages;
    vault.rules = rules;
    vault.portable = portable;
    vault.foreign = foreign;
    scrub_cached_secrets(vault);
    vault.secrets_missing = false;
    Ok(Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), Value::Array(v))).collect::<Map<_, _>>()))
}

pub(crate) fn scrub_cached_secrets(vault: &mut Vault) {
    fn clean(record: &mut Value, kind: &str) {
        let Some(fields) = record.as_object_mut() else { return };
        let children: &[(&str, &str)] = match kind {
            "identities" | "identities-of-host" => {
                fields.remove("password");
                &[("ssh_key", "sshKeys")]
            }
            "sshKeys" => {
                fields.remove("private_key");
                fields.remove("passphrase");
                &[]
            }
            "hosts" | "groups" => &[("ssh_config", "config"), ("telnet_config", "config")],
            "config" | "telnetConfigs" | "sshConfigs-of-host" | "sshConfigs-of-group" => &[("identity", "identities"), ("proxy", "proxies")],
            "proxies" => &[("identity", "identities")],
            _ => &[],
        };
        for &(field, kind) in children {
            if let Some(child) = fields.get_mut(field) { clean(child, kind); }
        }
    }
    for (name, value) in &mut vault.portable {
        clean(value, name.split('|').next().unwrap_or(""));
    }
    for name in FOREIGN {
        for record in vault.foreign.get_mut(name).and_then(Value::as_array_mut).into_iter().flatten() {
            clean(record, name);
        }
    }
}

pub struct VaultDevice<'a> {
    pub vault: &'a mut Vault,
    pub now: String,
    /// Takes the encrypted backup before an import replaces the data.
    pub backup: Box<dyn FnMut(&Vault) -> Result<(), String> + 'a>,
}

impl Device for VaultDevice<'_> {
    fn export(&mut self) -> Result<Value, String> {
        crate::sync::validate_snapshot(&export(self.vault, &self.now))
    }

    fn import(&mut self, snapshot: &Value, ids: &Ids) -> Result<Value, String> {
        import(self.vault, snapshot, ids)
    }

    fn backup(&mut self, _: &Value) -> Result<(), String> {
        (self.backup)(self.vault)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::validate_snapshot;

    const NOW: &str = "2026-11-13T00:00:00.000Z";

    fn sample() -> Vault {
        let mut vault = Vault::default();
        vault.groups.push(Group { id: 1, label: "work".into(), parent: None });
        vault.groups.push(Group { id: 2, label: "db".into(), parent: Some(1) });
        vault.keys.push(SshKey { id: 3, label: "deploy".into(), kind: "ED25519".into(), private_key: Some("PRIVATE".into()), public_key: Some("ssh-ed25519 AAAA".into()), passphrase: None, certificate: None });
        vault.identities.push(Identity { id: 4, label: "ops".into(), username: "ops".into(), password: Some("pw".into()), key: Some(3), ..Identity::default() });
        let host = |id, label: &str| Host { id, label: label.into(), address: format!("{label}.lan"), os: None, group: Some(2), username: None, tags: vec![], port: None, password: None, key: None, identity: None, settings: HostSettings::default() };
        vault.hosts.push(Host { username: Some("root".into()), password: Some("secret".into()), port: Some(2222), tags: vec!["prod".into()], ..host(5, "web") });
        vault.hosts.push(Host { identity: Some(4), ..host(6, "api") });
        vault.packages.push(SnippetPackage { id: 9, label: "tools".into() });
        vault.snippets.push(Snippet { id: 7, label: "top".into(), script: "top".into(), package: Some(9), targets: vec![5, 6] });
        vault.rules.push(ForwardingRule { id: 8, label: "pg".into(), kind: RuleKind::Local, host: Some(5), bind_address: "127.0.0.1".into(), port: Some(15432), destination: "127.0.0.1".into(), destination_port: Some(5432) });
        vault
    }

    /// The parts of a vault a snapshot carries, ids aside.
    fn shape(vault: &Vault) -> Value {
        let label_of_group = |id: Option<u64>| id.and_then(|g| vault.group(g)).map(|g| g.label.clone());
        let label_of_host = |id: Option<u64>| id.and_then(|h| vault.host(h)).map(|h| h.label.clone());
        let mut hosts: Vec<Value> = vault
            .hosts
            .iter()
            .map(|h| json!([h.label, h.address, label_of_group(h.group), h.username, h.password, h.port, h.tags,
                h.key.and_then(|k| vault.key(k)).map(|k| k.label.clone()), h.identity.and_then(|i| vault.identity(i)).map(|i| i.label.clone())]))
            .collect();
        hosts.sort_by_key(|v| v.to_string());
        json!({
            "hosts": hosts,
            "groups": vault.groups.iter().map(|g| json!([g.label, label_of_group(g.parent)])).collect::<Vec<_>>(),
            "keys": vault.keys.iter().map(|k| json!([k.label, k.private_key, k.public_key])).collect::<Vec<_>>(),
            "identities": vault.identities.iter().map(|i| json!([i.label, i.username, i.password, i.key.and_then(|k| vault.key(k)).map(|k| k.label.clone())])).collect::<Vec<_>>(),
            "snippets": vault.snippets.iter().map(|s| json!([s.label, s.script, s.package.and_then(|p| vault.package(p)).map(|p| p.label.clone()), s.targets.iter().map(|h| label_of_host(Some(*h))).collect::<Vec<_>>()])).collect::<Vec<_>>(),
            "packages": vault.packages.iter().map(|p| p.label.clone()).collect::<Vec<_>>(),
            "rules": vault.rules.iter().map(|r| json!([r.label, label_of_host(r.host), r.port, r.destination, r.destination_port])).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn ungrouped_hosts_keep_their_references_in_the_snapshot() {
        let mut vault = sample();
        vault.foreign = json!({"workspaceTemplates": [{"local_id": 50, "label": "mixed", "workspaceTerminals": [
            {"protocol": "local"}, {"protocol": "ssh", "host": {"local_id": 5}}
        ]}]});
        let mut invalid = export(&vault, NOW);
        invalid["workspaceTemplates"][0]["workspaceTerminals"][0]["protocol"] = json!("ssh");
        assert!(validate_snapshot(&invalid).is_err());
        validate_snapshot(&export(&vault, NOW)).unwrap();
        vault.remove_group(2);
        assert_eq!(vault.rules[0].host, Some(5));
        assert_eq!(vault.snippets[0].targets, [5, 6]);
        let snapshot = validate_snapshot(&export(&vault, NOW)).unwrap();
        let hosts = snapshot["hosts"].as_array().unwrap();
        assert_eq!(hosts.len(), 2);
        assert!(hosts.iter().all(|h| h["group"].is_null()));
        assert_eq!(snapshot["workspaceTemplates"][0]["workspaceTerminals"][1]["host"]["local_id"], 5);
    }

    #[test]
    fn imported_deletion_retires_the_old_host_id() {
        let mut vault = sample();
        vault.hosts[0].id = 900;
        import(&mut vault, &empty_snapshot(NOW), &Ids::new()).unwrap();
        assert!(vault.hosts.is_empty());
        let persisted: Vault = serde_json::from_value(serde_json::to_value(&vault).unwrap()).unwrap();
        assert!(persisted.next_id() > 900);
    }

    #[test]
    fn old_cache_loses_duplicate_secrets_and_keeps_extension_fields() {
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path().join("vault.bin"), [7; 32]);
        let snapshot = validate_snapshot(&export(&sample(), NOW)).unwrap();
        let mut vault = Vault::default();
        import(&mut vault, &snapshot, &Ids::new()).unwrap();
        let key_id = vault.keys[0].id;
        let identity = vault.identities[0].id;
        let host = vault.hosts[0].id;
        vault.portable.get_mut(&key("identities", identity)).unwrap()["password"] = json!("old-pw");
        vault.portable.get_mut(&key("sshKeys", key_id)).unwrap()["private_key"] = json!("old-private");
        vault.portable.get_mut(&key("hosts", host)).unwrap()["extension"] = json!({"identity": {"password": "extension value"}});
        store.save(&vault).unwrap();
        let mut loaded = store.load().unwrap().unwrap();
        let cached = serde_json::to_string(&loaded.portable).unwrap();
        for duplicate in ["old-pw", "old-private", "PRIVATE", "\"secret\"", "\"pw\""] { assert!(!cached.contains(duplicate)); }
        store.save(&loaded).unwrap();
        loaded = store.load().unwrap().unwrap();
        let snapshot = validate_snapshot(&export(&loaded, NOW)).unwrap();
        assert_eq!(snapshot["hosts"][0]["extension"]["identity"]["password"], "extension value");
        assert_eq!(shape(&loaded), shape(&sample()));
        assert_eq!(snapshot["sshKeys"][0]["private_key"], "PRIVATE");
        assert!(snapshot["identities"].as_array().unwrap().iter().any(|i| i["password"] == "pw"));
        loaded.remove_key(key_id);
        assert!(loaded.identities[0].key.is_none());
        assert_eq!(loaded.identities[0].subtitle(), "Auth password");
        loaded.remove_identity(identity);
        assert!(!loaded.portable.contains_key(&key("sshKeys", key_id)));
        assert!(!loaded.portable.contains_key(&key("identities", identity)));
        validate_snapshot(&export(&loaded, NOW)).unwrap();
    }

    #[test]
    fn a_vault_survives_export_and_import() {
        let vault = sample();
        let snapshot = validate_snapshot(&export(&vault, NOW)).unwrap();
        assert_eq!(snapshot["identities"].as_array().unwrap().len(), 2, "ops and web's own hidden identity");
        let web = snapshot["hosts"].as_array().unwrap().iter().find(|h| h["label"] == "web").unwrap();
        assert_eq!(web["ssh_config"]["port"], 2222);
        let mut copy = Vault { history: vec![crate::vault::HistoryEntry::default()], ..Vault::default() };
        let pairs = import(&mut copy, &snapshot, &Ids::new()).unwrap();
        assert_eq!(shape(&copy), shape(&vault));
        assert_eq!(copy.history.len(), 1, "device-local history stays");
        assert_eq!(pairs["hosts"].as_array().unwrap().len(), 2);
        assert!(!copy.secrets_missing);
    }

    #[test]
    fn synced_identity_keeps_its_credentials_in_the_keychain_and_login_picker() {
        let source = sample();
        let snapshot = crate::sync::to_sync_form(&export(&source, NOW), &mut Ids::new());
        let mut vault = Vault::default();
        import(&mut vault, &validate_snapshot(&snapshot).unwrap(), &Ids::new()).unwrap();
        let host = vault.hosts.iter().find(|h| h.identity.is_some()).unwrap();
        let (_, password, key) = vault.credentials(host);
        assert!(password == source.identities[0].password);
        assert!(key.unwrap().private_key == source.keys[0].private_key);
        assert_eq!(vault.identities[0].subtitle(), "Auth password and key");
        assert_eq!(crate::login::IdentityChoice::all(&vault)[0].subtitle, "Auth password and key");

        vault.identities[0].has_password = false;
        vault.identities[0].has_key = false;
        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path().join("vault.bin"), [7; 32]);
        store.save(&vault).unwrap();
        let reopened = store.load().unwrap().unwrap();
        assert_eq!(reopened.identities[0].subtitle(), "Auth password and key");
    }

    #[test]
    fn sync_import_preserves_host_ids_and_translates_workspace_references() {
        let mut vault = sample();
        vault.history.push(crate::vault::HistoryEntry { host: Some(5), ..Default::default() });
        vault.shell_history.push(crate::vault::ShellCommand { host: Some(5), ..Default::default() });
        vault.foreign = json!({"workspaceTemplates": [{
            "local_id": 11, "label": "web", "workspaceTerminals": [
                {"id": "terminal", "protocol": "ssh", "host": { "local_id": 5 }}
            ]
        }]});
        let local = validate_snapshot(&export(&vault, NOW)).unwrap();
        let mut matched = Ids::new();
        let mut remote = crate::sync::to_sync_form(&local, &mut matched);
        remote["hosts"][0]["label"] = json!("updated");
        let remote = validate_snapshot(&remote).unwrap();

        let mut fresh = Vault::default();
        import(&mut fresh, &remote, &Ids::new()).unwrap();
        let templates = crate::workspace_template::templates(&fresh);
        let id = fresh.hosts.iter().find(|host| host.label == "updated").unwrap().id;
        assert_eq!(templates[0].workspace_terminals[0].target(&fresh), Some(crate::workspace_template::Target::Host(id)));

        import(&mut vault, &remote, &matched).unwrap();
        assert_eq!(vault.history[0].host, Some(5));
        assert_eq!(vault.shell_history[0].host, Some(5));
        assert_eq!(vault.host(5).unwrap().label, "updated");
        let templates = crate::workspace_template::templates(&vault);
        assert_eq!(templates[0].id, 11);
        assert_eq!(templates[0].workspace_terminals[0].target(&vault), Some(crate::workspace_template::Target::Host(5)));
        validate_snapshot(&export(&vault, NOW)).unwrap();
    }

    #[test]
    fn gateway_reference_follows_the_imported_host_id() {
        let mut v = sample();
        v.hosts[0].settings.gateway = Some(v.hosts[1].id);
        let card = &mut v.hosts[0].settings.card;
        card.environment = "DEV".into();
        card.favorite = true;
        card.projects.push(("app".into(), "/app".into()));
        let snapshot = validate_snapshot(&export(&v, NOW)).unwrap();
        let mut copy = Vault::default();
        import(&mut copy, &snapshot, &Ids::new()).unwrap();
        let web = copy.hosts.iter().find(|h| h.label == "web").unwrap();
        let hop = copy.host(web.settings.gateway.unwrap()).unwrap();
        assert_eq!(hop.label, v.hosts[1].label);
        assert_eq!(web.settings.card, v.hosts[0].settings.card);
        let target = crate::session::SshTarget::for_host(web, &copy);
        let gateway = target.options.gateway.unwrap().unwrap();
        assert_eq!(gateway.username, copy.credentials(hop).0);
        assert_eq!(gateway.password, copy.credentials(hop).1);
    }


    #[test]
    fn host_settings_travel_in_the_legacy_fields() {
        let mut vault = sample();
        vault.hosts[0].settings = HostSettings {
            card: Default::default(), gateway: None,
            vpn: Some(uuid::Uuid::new_v4()),
            desktop: None,
            ctrl_h_backspace: true,
            agent_forwarding: true,
            charset: Some("KOI8-R".into()),
            env: vec![EnvVar { name: "LANG".into(), value: "C".into() }],
            startup_snippet: Some(7),
            startup_command: None,
            color_scheme: Some(json!("Night Owl")),
            route: crate::session::SshRoute {
                jumps: "operator@jump.invalid".into(),
                proxy: "socks5://proxy.invalid:1080".into(),
                identity_files: vec!["~/.ssh/testkey".into()],
            },
        };
        let snapshot = validate_snapshot(&export(&vault, NOW)).unwrap();
        let web = snapshot["hosts"].as_array().unwrap().iter().find(|h| h["label"] == "web").unwrap();
        assert_eq!(web["backspace"], "legacy");
        let config = &web["ssh_config"];
        assert_eq!((config["agent_forwarding"].clone(), config["charset"].clone()), (json!(true), json!("KOI8-R")));
        assert_eq!(config["env_variables"], json!([{"name": "LANG", "value": "C"}]));
        assert_eq!(config["color_scheme"], "Night Owl");
        let mut copy = Vault::default();
        import(&mut copy, &snapshot, &Ids::new()).unwrap();
        let web = copy.hosts.iter().find(|h| h.label == "web").unwrap();
        let snippet = copy.snippets.iter().find(|s| s.label == "top").unwrap().id;
        assert_eq!(web.settings, HostSettings { startup_snippet: Some(snippet), ..vault.hosts[0].settings.clone() });
        assert_eq!(copy.hosts.iter().find(|h| h.label == "api").unwrap().settings, HostSettings::default(), "defaults stay empty");
        let target = crate::session::SshTarget::for_host(web, &copy);
        assert_eq!(target.options.vpn, vault.hosts[0].settings.vpn);
        copy.hosts.iter_mut().find(|h| h.label == "web").unwrap().settings.vpn = None;
        assert!(export(&copy, NOW)["hosts"].as_array().unwrap().iter().all(|h| h.get("termian_vpn").is_none()));
    }

    #[test]
    fn rdp_identity_round_trips_without_becoming_an_ssh_choice() {
        let mut vault = sample();
        let mut identity = vault.identities[0].clone();
        identity.id = vault.next_id();
        identity.key = None;
        identity.kind = crate::vault::IdentityKind::Rdp { domain: "LAB".into() };
        vault.hosts[0].identity = Some(identity.id);
        vault.hosts[0].settings.desktop = Some(crate::desktop_host::Desktop::Rdp {
            domain: String::new(), resolution: None,
        });
        vault.save_identity(identity.clone());
        let snapshot = validate_snapshot(&export(&vault, NOW)).unwrap();
        let mut copy = Vault::default();
        import(&mut copy, &snapshot, &Ids::new()).unwrap();
        let host = copy.hosts.iter().find(|h| h.settings.desktop.is_some()).unwrap();
        assert_eq!(copy.host_identity(host).unwrap().kind, identity.kind);
        assert_eq!(copy.credentials(host).1, identity.password);
        assert_eq!(crate::login::IdentityChoice::all(&copy).len(), 1);
    }

    #[test]
    fn desktop_hosts_round_trip() {
        use crate::desktop_host::{Desktop, Resolution, VncTransport};
        let mut vault = sample();
        let old: Desktop = serde_json::from_str(r#"{"Rdp":{"domain":"LAB"}}"#).unwrap();
        assert_eq!(old, Desktop::Rdp { domain: "LAB".into(), resolution: None });
        let fixed: Desktop = serde_json::from_str(r#"{"Rdp":{"domain":"LAB","resolution":[1920,1080]}}"#).unwrap();
        assert_eq!(fixed, Desktop::Rdp { domain: "LAB".into(), resolution: Some(Resolution::Fixed((1920, 1080))) });
        let auto = Desktop::Rdp { domain: String::new(), resolution: Some(Resolution::Auto) };
        let json = serde_json::to_string(&auto).unwrap();
        assert_eq!(json, r#"{"Rdp":{"domain":"","resolution":"Auto"}}"#);
        assert_eq!(serde_json::from_str::<Desktop>(&json).unwrap(), auto);
        vault.hosts[0].settings.desktop = Some(fixed);
        vault.hosts[0].port = None;
        vault.hosts[1].settings.desktop = Some(Desktop::Vnc(VncTransport::Tls));
        vault.hosts[1].port = Some(5901);
        let snapshot = validate_snapshot(&export(&vault, NOW)).unwrap();
        let mut copy = Vault::default();
        import(&mut copy, &snapshot, &Ids::new()).unwrap();
        for host in &vault.hosts {
            let saved = copy.hosts.iter().find(|h| h.label == host.label).unwrap();
            assert_eq!(saved.settings.desktop, host.settings.desktop);
            assert_eq!(saved.port, host.port);
            assert_eq!(saved.subtitle(), host.subtitle());
        }
    }

    #[test]
    fn startup_command_round_trips_and_can_be_cleared() {
        let command = "  printf '%s\\n' ready\npwd\n";
        let mut vault = sample();
        vault.hosts[0].settings.startup_snippet = Some(7);
        assert_eq!(vault.hosts[0].settings.startup_text(&vault), "top");
        vault.hosts[0].settings.set_startup_command(command.into());
        vault.remove_snippet(7);

        let snapshot = validate_snapshot(&export(&vault, NOW)).unwrap();
        let config = &snapshot["hosts"][0]["ssh_config"];
        assert_eq!(config["startup_command"], command);
        assert!(config["startup_snippet"].is_null());
        let sync = crate::sync::to_sync_form(&snapshot, &mut Ids::new());
        let mut copy = Vault::default();
        import(&mut copy, &sync, &Ids::new()).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let store = crate::store::Store::new(dir.path().join("vault.bin"), [7; 32]);
        store.save(&copy).unwrap();
        let mut reopened = store.load().unwrap().unwrap();
        let index = reopened.hosts.iter().position(|h| h.label == "web").unwrap();
        let settings = &reopened.hosts[index].settings;
        assert_eq!(settings.startup_snippet, None);
        assert_eq!(settings.ssh_startup(&reopened, None).as_deref(), Some(command));
        assert_eq!(settings.ssh_startup(&reopened, Some("pwd".into())).as_deref(), Some("pwd"));

        reopened.hosts[index].settings.set_startup_command("  \n".into());
        assert_eq!(reopened.hosts[index].settings.ssh_startup(&reopened, None), None);
        reopened.hosts[index].settings.set_startup_command(String::new());
        let snapshot = validate_snapshot(&export(&reopened, NOW)).unwrap();
        let web = snapshot["hosts"].as_array().unwrap().iter().find(|h| h["label"] == "web").unwrap();
        assert!(web["ssh_config"].get("startup_command").is_none());
        assert!(web["ssh_config"]["startup_snippet"].is_null());
    }

    #[test]
    fn fields_and_collections_this_client_does_not_model_survive() {
        let mut snapshot = validate_snapshot(&export(&sample(), NOW)).unwrap();
        let config_id = snapshot["hosts"][0]["ssh_config"]["local_id"].clone();
        for config in snapshot["sshConfigs"].as_array_mut().unwrap() {
            if config["local_id"] == config_id {
                config["env_variables"] = json!([{"name": "LANG", "value": "C"}]);
            }
        }
        snapshot["hosts"][0]["backspace"] = json!("ctrl-h");
        snapshot["sshKeys"][0]["certificates"] = json!([{"local_id": 99, "certificate": "cert"}]);
        snapshot["snippetPackages"][0]["analytics_id"] = json!("pkg");
        snapshot["settings"] = json!({"settings_font_size": 14});
        let snapshot = validate_snapshot(&snapshot).unwrap();
        let mut vault = Vault::default();
        import(&mut vault, &snapshot, &Ids::new()).unwrap();
        vault.hosts[0].label = "renamed".into();
        let again = validate_snapshot(&export(&vault, NOW)).unwrap();
        let host = again["hosts"].as_array().unwrap().iter().find(|h| h["label"] == "renamed").unwrap();
        assert_eq!(host["backspace"], "ctrl-h");
        let config_id = host["ssh_config"]["local_id"].clone();
        let config = again["sshConfigs"].as_array().unwrap().iter().find(|c| c["local_id"] == config_id).unwrap();
        assert_eq!(config["env_variables"][0]["name"], "LANG");
        assert_eq!(again["sshKeys"][0]["certificates"][0]["certificate"], "cert");
        assert_eq!(again["sshKeys"][0]["certificates"][0]["local_id"], 99, "the certificate keeps its id");

        // Edited in the key form: the text changes, clearing it drops the certificate.
        let mut edited = vault.clone();
        edited.keys[0].certificate = Some("new cert".into());
        assert_eq!(export(&edited, NOW)["sshKeys"][0]["certificates"], json!([{"local_id": 99, "certificate": "new cert"}]));
        edited.keys[0].certificate = None;
        assert_eq!(export(&edited, NOW)["sshKeys"][0]["certificates"], json!([]));
        assert_eq!((again["snippetPackages"][0]["label"].as_str(), again["snippetPackages"][0]["analytics_id"].as_str()), (Some("tools"), Some("pkg")));
        assert_eq!(again["settings"]["settings_font_size"], 14);
    }

    #[test]
    fn export_with_a_reserved_config_id() {
        let mut vault = sample();
        let id = export(&vault, NOW)["hosts"][0]["ssh_config"]["local_id"].as_u64().unwrap();
        vault.portable.insert(key("sshConfigs-of-host", vault.hosts[1].id), json!({"local_id": id, "extension": "kept"}));

        let snapshot = validate_snapshot(&export(&vault, NOW)).unwrap();
        let first = &snapshot["hosts"][0]["ssh_config"];
        let second = &snapshot["hosts"][1]["ssh_config"];
        assert_ne!(first["local_id"], second["local_id"]);
        assert_eq!(second["local_id"], id);
        assert_eq!(second["extension"], "kept");
        assert_eq!(first["port"], 2222);
        assert_eq!(second["port"], 22);
    }

    #[test]
    fn export_with_a_shared_config() {
        let mut base = empty_snapshot(NOW);
        base["sshConfigs"] = json!([{"local_id": "config", "port": 2222, "extension": "kept"}]);
        base["hosts"] = json!([
            {"local_id": "one", "label": "one", "ssh_config": {"local_id": "config"}},
            {"local_id": "two", "label": "two", "ssh_config": {"local_id": "config"}}
        ]);
        let mut invalid = base.clone();
        invalid["sshConfigs"] = json!([base["sshConfigs"][0], base["sshConfigs"][0]]);
        assert!(validate_snapshot(&invalid).unwrap_err().contains("sshConfigs contains duplicate id"));
        let base = validate_snapshot(&base).unwrap();
        let mut vault = Vault::default();
        import(&mut vault, &base, &Ids::new()).unwrap();

        let snapshot = validate_snapshot(&export(&vault, NOW)).unwrap();
        assert_eq!(snapshot["sshConfigs"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["hosts"][0]["ssh_config"], snapshot["hosts"][1]["ssh_config"]);
        assert_eq!(snapshot["hosts"][1]["ssh_config"]["extension"], "kept");

        vault.hosts[0].port = Some(2223);
        let snapshot = validate_snapshot(&export(&vault, NOW)).unwrap();
        assert_eq!(snapshot["sshConfigs"].as_array().unwrap().len(), 2);
        assert_ne!(snapshot["hosts"][0]["ssh_config"]["local_id"], snapshot["hosts"][1]["ssh_config"]["local_id"]);
        assert_eq!(snapshot["hosts"][0]["ssh_config"]["port"], 2223);
        assert_eq!(snapshot["hosts"][1]["ssh_config"]["port"], 2222);
        assert_eq!(snapshot["hosts"][0]["ssh_config"]["extension"], "kept");
    }

    #[test]
    fn shared_group_configs_keep_their_local_and_cloud_ids() {
        let mut snapshot = empty_snapshot(NOW);
        snapshot["sshConfigs"] = json!([{"local_id": "config", "port": 2200}]);
        snapshot["groups"] = json!([
            {"local_id": "one", "ssh_config": {"local_id": "config"}},
            {"local_id": "two", "ssh_config": {"local_id": "config"}}
        ]);
        let mut vault = Vault::default();
        let pairs = import(&mut vault, &validate_snapshot(&snapshot).unwrap(), &Ids::new()).unwrap();
        let local = validate_snapshot(&export(&vault, NOW)).unwrap();
        assert_eq!(local["sshConfigs"].as_array().unwrap().len(), 1);
        assert_eq!(local["sshConfigs"][0]["local_id"], pairs["sshConfigs"][0][1]);
        let cloud = crate::sync::to_sync_form(&local, &mut crate::sync::ids_from_import(&pairs));
        assert_eq!(cloud["sshConfigs"], snapshot["sshConfigs"]);
        for group in cloud["groups"].as_array().unwrap() {
            assert_eq!(group["ssh_config"], snapshot["sshConfigs"][0]);
        }
    }

    #[test]
    fn new_hosts_on_the_cloud_keep_their_original_shared_credentials() {
        let (url, _) = crate::cloud::tests::server();
        let settings = crate::cloud::tests::config(&url);
        let cloud = settings.validate().unwrap();
        let mut base = empty_snapshot(NOW);
        base["sshConfigs"] = json!([{"local_id": "config", "identity": {"local_id": "account"}}]);
        base["identities"] = json!([{"local_id": "account", "is_visible": false, "username": "first", "password": "original"}]);
        let host = |name: &str| json!({"local_id": name, "label": name, "ssh_config": {"local_id": "config"}});
        base["hosts"] = json!([host("one"), host("two")]);
        cloud.upload(&base, crate::cloud::Condition::Create).unwrap();
        let mut vault = crate::self_cloud::fetch_new_vault(&settings).unwrap();
        vault.cloud = Some(settings);
        let (status, _) = crate::self_cloud::checked_preview(&vault).unwrap();
        assert!(matches!(status, crate::self_cloud::Preview::Synced));
        let client = vault.hosts.iter_mut().find(|host| host.label == "one").unwrap();
        client.password = Some("changed".into());
        let revision = cloud.fetch().unwrap().unwrap().revision.unwrap();
        base["hosts"].as_array_mut().unwrap().push(host("three"));
        cloud.upload(&base, crate::cloud::Condition::Revision(revision)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let backups = crate::store::Store::new(dir.path().join("vault.bin"), [7; 32]).cloud_backups();
        crate::self_cloud::sync(&mut vault, &backups).unwrap();
        let logins = |vault: &Vault| vault.hosts.iter().map(|h| (h.label.clone(), h.password.clone().unwrap())).collect::<BTreeMap<_, _>>();
        let expected: BTreeMap<_, _> = [("one", "changed"), ("two", "original"), ("three", "original")].map(|(h, p)| (h.to_owned(), p.to_owned())).into();
        assert!(logins(&vault) == expected);
        let fresh = crate::self_cloud::fetch_new_vault(vault.cloud.as_ref().unwrap()).unwrap();
        assert!(logins(&fresh) == expected);
        assert!(matches!(crate::self_cloud::checked_preview(&vault).unwrap().0, crate::self_cloud::Preview::Synced));
    }

    #[test]
    fn exporting_twice_after_an_import_gives_the_same_digests() {
        let snapshot = validate_snapshot(&export(&sample(), NOW)).unwrap();
        let mut vault = Vault::default();
        import(&mut vault, &snapshot, &Ids::new()).unwrap();
        let first = validate_snapshot(&export(&vault, NOW)).unwrap();
        let second = validate_snapshot(&export(&vault, NOW)).unwrap();
        assert_eq!(crate::sync::digests_of(Some(&first)), crate::sync::digests_of(Some(&second)));
    }

    #[test]
    fn two_native_vaults_converge_through_the_cloud() {
        let (url, _) = crate::cloud::tests::server();
        let cloud = crate::cloud::tests::config(&url).validate().unwrap();
        let mut a = sample();
        let mut b = Vault::default();
        b.hosts.push(Host { id: 1, label: "laptop".into(), address: "10.0.0.9".into(), os: None, group: None, username: Some("me".into()), tags: vec![], port: None, password: None, key: None, identity: None, settings: HostSettings::default() });
        let round = |vault: &mut Vault| {
            let saved = vault.sync_state.take();
            let outcome = {
                let mut device = VaultDevice { vault: &mut *vault, now: NOW.into(), backup: Box::new(|_| Ok(())) };
                crate::sync::sync_once(saved, "server", &mut device, &cloud, NOW).unwrap()
            };
            assert_eq!(outcome.resolved_conflicts, 0);
            vault.sync_state = outcome.state;
        };
        round(&mut a);
        round(&mut b);
        round(&mut a);
        let labels = |v: &Vault| {
            let mut l: Vec<String> = v.hosts.iter().map(|h| h.label.clone()).collect();
            l.sort();
            l
        };
        assert_eq!(labels(&a), ["api", "laptop", "web"]);
        assert_eq!(labels(&b), ["api", "laptop", "web"]);
        let web = b.hosts.iter().find(|h| h.label == "web").unwrap();
        assert_eq!((web.username.as_deref(), web.password.as_deref(), web.port), (Some("root"), Some("secret"), Some(2222)));
        // An edit on one device reaches the other; nothing else moves.
        b.hosts.iter_mut().find(|h| h.label == "laptop").unwrap().address = "10.0.0.10".into();
        round(&mut b);
        round(&mut a);
        assert_eq!(a.hosts.iter().find(|h| h.label == "laptop").unwrap().address, "10.0.0.10");
        assert_eq!(shape(&a), shape(&b));
    }

    #[test]
    fn keys_from_the_legacy_profile_without_a_private_part_are_not_exported() {
        let mut vault = sample();
        vault.keys.push(SshKey { id: 50, label: "legacy".into(), kind: "RSA".into(), ..SshKey::default() });
        let snapshot = export(&vault, NOW);
        assert!(!snapshot["sshKeys"].as_array().unwrap().iter().any(|k| k["label"] == "legacy"));
    }
}

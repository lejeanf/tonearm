//! Devices, rules and their last runs, saved in `automations.json` in the state directory
//! (written to a private temp file and renamed). A file that can't be read is never
//! overwritten: the store comes up empty and refuses changes, and the file stays for the
//! operator to fix.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tonearm_proto::automation::{
    Action, Device, LastRun, MAX_DEVICES, MAX_NAME, MAX_RULES, Outcome, Rule, Trigger,
    validate_rule,
};

pub const FILE_NAME: &str = "automations.json";
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Default, Serialize, Deserialize)]
struct FileData {
    version: u32,
    next_device: u32,
    next_rule: u32,
    devices: Vec<Device>,
    rules: Vec<Rule>,
    last_runs: Vec<LastRun>,
    /// Rule id → time of its last complete run (once-a-day).
    last_ok: BTreeMap<u32, u64>,
}

#[derive(Debug)]
pub struct Store {
    path: Option<PathBuf>,
    data: FileData,
    blocked: Option<String>,
}

impl Store {
    pub fn open(dir: Option<&Path>) -> Self {
        let path = dir.map(|d| d.join(FILE_NAME));
        let mut store = Self {
            path: path.clone(),
            data: FileData {
                version: SCHEMA_VERSION,
                next_device: 1,
                next_rule: 1,
                ..FileData::default()
            },
            blocked: None,
        };
        let Some(path) = path else { return store };
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<FileData>(&text) {
                Ok(d) if d.version == SCHEMA_VERSION => store.data = d,
                Ok(d) => {
                    store.blocked = Some(format!("written by a newer Tonearm (v{})", d.version));
                }
                Err(e) => store.blocked = Some(format!("damaged: {e}")),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => store.blocked = Some(format!("unreadable: {e}")),
        }
        if let Some(why) = &store.blocked {
            tracing::warn!(file = %path.display(), "automations file not used: {why}");
        }
        store
    }

    pub fn devices(&self) -> &[Device] {
        &self.data.devices
    }

    pub fn rules(&self) -> &[Rule] {
        &self.data.rules
    }

    pub fn last_runs(&self) -> &[LastRun] {
        &self.data.last_runs
    }

    pub fn device(&self, id: u32) -> Option<&Device> {
        self.data.devices.iter().find(|d| d.id == id)
    }

    pub fn rule(&self, id: u32) -> Option<&Rule> {
        self.data.rules.iter().find(|r| r.id == id)
    }

    pub fn last_ok(&self, rule: u32) -> Option<u64> {
        self.data.last_ok.get(&rule).copied()
    }

    fn writable(&self) -> Result<(), String> {
        match &self.blocked {
            Some(why) => Err(format!(
                "The automations file can't be used ({why}): fix or move {FILE_NAME} in the state directory"
            )),
            None => Ok(()),
        }
    }

    fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = serde_json::to_vec_pretty(&self.data).map_err(|e| e.to_string())?;
        crate::update::write_atomic(path, &json, 0o600).map_err(|e| {
            tracing::warn!(file = %path.display(), error = %e, "cannot save automations");
            "The automations can't be saved".to_owned()
        })
    }

    /// Adds (`id` 0) or changes a device; returns its id. Model and password flag are the
    /// server's to set.
    pub fn put_device(&mut self, mut d: Device, has_password: bool) -> Result<u32, String> {
        self.writable()?;
        let name = d.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control)
        {
            return Err(format!("The name must be 1 to {MAX_NAME} characters"));
        }
        if d.channel > 3 {
            return Err("Choose channel 1 to 4".into());
        }
        super::shelly::Addr::parse(&d.addr)?;
        d.name = name;
        d.addr = d.addr.trim().to_owned();
        d.has_password = has_password;
        d.model = d
            .model
            .chars()
            .filter(|c| !c.is_control())
            .take(48)
            .collect();
        if d.id == 0 {
            if self.data.devices.len() >= MAX_DEVICES {
                return Err(format!("At most {MAX_DEVICES} devices"));
            }
            d.id = self.data.next_device;
            self.data.next_device += 1;
            self.data.devices.push(d.clone());
        } else {
            let slot = self
                .data
                .devices
                .iter_mut()
                .find(|x| x.id == d.id)
                .ok_or("That device was removed")?;
            *slot = d.clone();
        }
        self.save()?;
        Ok(d.id)
    }

    pub fn remove_device(&mut self, id: u32) -> Result<(), String> {
        self.writable()?;
        if let Some(r) = self.data.rules.iter().find(|r| uses_device(r, id)) {
            return Err(format!(
                "The automation \u{201c}{}\u{201d} uses this device: change or delete it first",
                r.name
            ));
        }
        let before = self.data.devices.len();
        self.data.devices.retain(|d| d.id != id);
        if self.data.devices.len() == before {
            return Err("That device was removed".into());
        }
        self.save()
    }

    pub fn put_rule(&mut self, mut r: Rule) -> Result<u32, String> {
        self.writable()?;
        let ids: Vec<u32> = self.data.devices.iter().map(|d| d.id).collect();
        validate_rule(&r, &ids)?;
        r.name = r.name.trim().to_owned();
        for a in &mut r.actions {
            if let Action::PlayPlaylist { name, .. } = a {
                *name = name.trim().to_owned();
            }
        }
        if r.id == 0 {
            if self.data.rules.len() >= MAX_RULES {
                return Err(format!("At most {MAX_RULES} automations"));
            }
            r.id = self.data.next_rule;
            self.data.next_rule += 1;
            self.data.rules.push(r.clone());
        } else {
            let slot = self
                .data
                .rules
                .iter_mut()
                .find(|x| x.id == r.id)
                .ok_or("That automation was deleted")?;
            *slot = r.clone();
        }
        self.save()?;
        Ok(r.id)
    }

    pub fn remove_rule(&mut self, id: u32) -> Result<(), String> {
        self.writable()?;
        let before = self.data.rules.len();
        self.data.rules.retain(|r| r.id != id);
        if self.data.rules.len() == before {
            return Err("That automation was deleted".into());
        }
        self.data.last_runs.retain(|l| l.rule != id);
        self.data.last_ok.remove(&id);
        self.save()
    }

    pub fn enable_rule(&mut self, id: u32, on: bool) -> Result<(), String> {
        self.writable()?;
        let r = self
            .data
            .rules
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or("That automation was deleted")?;
        r.enabled = on;
        self.save()
    }

    pub fn record(&mut self, run: LastRun) {
        if run.outcome == Outcome::Ran {
            self.data.last_ok.insert(run.rule, run.ts_ms);
        }
        self.data.last_runs.retain(|l| l.rule != run.rule);
        self.data.last_runs.push(run);
        if self.blocked.is_none() {
            let _ = self.save();
        }
    }
}

pub fn uses_device(r: &Rule, id: u32) -> bool {
    matches!(
        r.trigger,
        Trigger::PowerAbove { device, .. }
            | Trigger::PowerBelow { device, .. }
            | Trigger::SwitchOn { device }
            | Trigger::SwitchOff { device }
            if device == id
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::automation::template;

    fn device() -> Device {
        Device {
            id: 0,
            name: "Coffee machine".into(),
            addr: "192.0.2.40".into(),
            channel: 0,
            model: "Shelly PlugSG3".into(),
            has_password: false,
        }
    }

    #[test]
    fn rules_and_runs_survive_a_restart() {
        let dir = tempdir();
        let mut s = Store::open(Some(&dir));
        let d = s.put_device(device(), true).unwrap();
        let mut r = template(0, d, "Morning");
        r.enabled = true;
        let id = s.put_rule(r).unwrap();
        s.record(LastRun {
            rule: id,
            ts_ms: 1_000,
            outcome: Outcome::Ran,
            reason: None,
        });
        s.record(LastRun {
            rule: id,
            ts_ms: 2_000,
            outcome: Outcome::Skipped,
            reason: Some("it already ran today at 07:42".into()),
        });
        let s = Store::open(Some(&dir));
        assert!(s.device(d).unwrap().has_password);
        assert!(s.rule(id).unwrap().enabled);
        assert_eq!(s.last_ok(id), Some(1_000), "a skip doesn't count as a run");
        assert_eq!(s.last_runs().len(), 1);
        assert_eq!(s.last_runs()[0].outcome, Outcome::Skipped);
    }

    #[test]
    fn a_device_in_use_cannot_be_removed() {
        let mut s = Store::open(None);
        let d = s.put_device(device(), false).unwrap();
        let id = s.put_rule(template(0, d, "Morning")).unwrap();
        assert!(s.remove_device(d).unwrap_err().contains("Coffee"));
        s.remove_rule(id).unwrap();
        s.remove_device(d).unwrap();
    }

    #[test]
    fn a_damaged_file_is_kept_and_blocks_changes() {
        let dir = tempdir();
        std::fs::write(dir.join(FILE_NAME), "{ not json").unwrap();
        let mut s = Store::open(Some(&dir));
        assert!(s.put_device(device(), false).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join(FILE_NAME)).unwrap(),
            "{ not json"
        );
    }

    #[test]
    fn bad_devices_are_refused() {
        let mut s = Store::open(None);
        let mut d = device();
        d.addr = "http://192.0.2.40/rpc".into();
        assert!(s.put_device(d, false).is_err());
        let mut d = device();
        d.channel = 9;
        assert!(s.put_device(d, false).is_err());
    }

    fn tempdir() -> PathBuf {
        let n: u64 = rand_u64();
        let dir = std::env::temp_dir().join(format!("tonearm-auto-{n:x}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rand_u64() -> u64 {
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).unwrap();
        u64::from_le_bytes(b)
    }
}

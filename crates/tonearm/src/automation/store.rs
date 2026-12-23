use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tonearm_proto::automation::{
    Action, Device, LastRun, MAX_DEVICES, MAX_NAME, MAX_RULES, Outcome, Rule, Trigger,
    validate_rule,
};

pub const FILE_NAME: &str = "automations.json";
const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct FileData {
    version: u32,
    next_device: u32,
    next_rule: u32,
    devices: Vec<Device>,
    rules: Vec<Rule>,
    last_runs: Vec<LastRun>,
    last_ok: BTreeMap<u32, u64>,
}

#[derive(Debug)]
pub struct Store {
    path: Option<PathBuf>,
    data: FileData,
    blocked: Option<String>,
    runs_unsaved: String,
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
            runs_unsaved: String::new(),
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

    fn save(&self, data: &FileData) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = serde_json::to_vec_pretty(data).map_err(|e| e.to_string())?;
        crate::fsutil::write_atomic(path, &json, 0o600).map_err(|e| {
            tracing::warn!(file = %path.display(), error = %e, "cannot save automations");
            let why = crate::fileerror::FileError::from(e);
            format!("The automations can't be saved: {why}")
        })
    }

    fn commit(&mut self, next: FileData) -> Result<(), String> {
        self.save(&next)?;
        self.data = next;
        self.runs_unsaved.clear();
        Ok(())
    }

    pub fn put_device(&mut self, mut d: Device, has_password: bool) -> Result<u32, String> {
        self.writable()?;
        let mut next = self.data.clone();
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
            if next.devices.len() >= MAX_DEVICES {
                return Err(format!("At most {MAX_DEVICES} devices"));
            }
            d.id = next.next_device;
            next.next_device += 1;
            next.devices.push(d.clone());
        } else {
            let slot = next
                .devices
                .iter_mut()
                .find(|x| x.id == d.id)
                .ok_or("That device was removed")?;
            *slot = d.clone();
        }
        self.commit(next)?;
        Ok(d.id)
    }

    pub fn remove_device(&mut self, id: u32) -> Result<(), String> {
        self.writable()?;
        let mut next = self.data.clone();
        if let Some(r) = next.rules.iter().find(|r| uses_device(r, id)) {
            return Err(format!(
                "The automation \u{201c}{}\u{201d} uses this device: change or delete it first",
                r.name
            ));
        }
        let had = next.devices.len();
        next.devices.retain(|d| d.id != id);
        if next.devices.len() == had {
            return Err("That device was removed".into());
        }
        self.commit(next)
    }

    pub fn put_rule(&mut self, mut r: Rule) -> Result<u32, String> {
        self.writable()?;
        let mut next = self.data.clone();
        let ids: Vec<u32> = next.devices.iter().map(|d| d.id).collect();
        validate_rule(&r, &ids)?;
        r.name = r.name.trim().to_owned();
        for a in &mut r.actions {
            if let Action::PlayPlaylist { name, .. } = a {
                *name = name.trim().to_owned();
            }
        }
        if r.id == 0 {
            if next.rules.len() >= MAX_RULES {
                return Err(format!("At most {MAX_RULES} automations"));
            }
            r.id = next.next_rule;
            next.next_rule += 1;
            next.rules.push(r.clone());
        } else {
            let slot = next
                .rules
                .iter_mut()
                .find(|x| x.id == r.id)
                .ok_or("That automation was deleted")?;
            *slot = r.clone();
        }
        self.commit(next)?;
        Ok(r.id)
    }

    pub fn remove_rule(&mut self, id: u32) -> Result<(), String> {
        self.writable()?;
        let mut next = self.data.clone();
        let had = next.rules.len();
        next.rules.retain(|r| r.id != id);
        if next.rules.len() == had {
            return Err("That automation was deleted".into());
        }
        next.last_runs.retain(|l| l.rule != id);
        next.last_ok.remove(&id);
        self.commit(next)
    }

    pub fn enable_rule(&mut self, id: u32, on: bool) -> Result<(), String> {
        self.writable()?;
        let mut next = self.data.clone();
        let r = next
            .rules
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or("That automation was deleted")?;
        r.enabled = on;
        self.commit(next)
    }

    pub fn record(&mut self, run: LastRun) {
        if run.outcome == Outcome::Ran {
            self.data.last_ok.insert(run.rule, run.ts_ms);
        }
        self.data.last_runs.retain(|l| l.rule != run.rule);
        self.data.last_runs.push(run);
        if self.blocked.is_none() {
            self.runs_unsaved = self.save(&self.data).err().unwrap_or_default();
        }
    }

    pub fn runs_unsaved(&self) -> &str {
        &self.runs_unsaved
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
    use crate::testing::TempDir;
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
        let dir = TempDir::new("auto");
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
    fn a_change_that_cannot_be_saved_is_taken_back() {
        let dir = TempDir::new("autounsaved");
        let mut s = Store::open(Some(&dir));
        let d = s.put_device(device(), false).unwrap();
        let spare = s.put_device(device(), false).unwrap();
        let id = s.put_rule(template(0, d, "Morning")).unwrap();
        let before = serde_json::to_value(&s.data).unwrap();
        let file = dir.join(FILE_NAME);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("in the way")).unwrap();
        let on = s.rule(id).unwrap().enabled;
        let refused = [
            s.put_device(device(), false).map(drop),
            s.remove_device(spare),
            s.put_rule(template(0, d, "Evening")).map(drop),
            s.enable_rule(id, !on),
            s.remove_rule(id),
        ];
        assert!(refused.iter().all(Result::is_err), "{refused:?}");
        assert_eq!(serde_json::to_value(&s.data).unwrap(), before);
    }

    #[test]
    fn a_run_that_cannot_be_saved_is_kept_and_said_until_a_save_works() {
        let dir = TempDir::new("autorun");
        let mut s = Store::open(Some(&dir));
        let d = s.put_device(device(), false).unwrap();
        let id = s.put_rule(template(0, d, "Morning")).unwrap();
        let run = |ts_ms| LastRun {
            rule: id,
            ts_ms,
            outcome: Outcome::Ran,
            reason: None,
        };
        s.record(run(1_000));
        assert_eq!(s.runs_unsaved(), "");
        let file = dir.join(FILE_NAME);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("in the way")).unwrap();
        s.record(run(2_000));
        assert_eq!(s.last_ok(id), Some(2_000), "it must not run twice today");
        assert!(s.runs_unsaved().contains("can't be saved"));
        std::fs::remove_dir_all(&file).unwrap();
        s.enable_rule(id, true).unwrap();
        assert_eq!(s.runs_unsaved(), "");
        assert_eq!(Store::open(Some(&dir)).last_ok(id), Some(2_000));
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
        let dir = TempDir::new("auto");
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
}

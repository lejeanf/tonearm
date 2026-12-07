//! Automation commands over the WebSocket. All of them are admin actions when the admin token
//! is on (they reach devices on the network, store passwords and run things unattended).

use tonearm_proto::{Ack, AutomationReply, Command, ServerMsg};

use super::server::AppState;

pub(super) fn is_automation_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::DeviceSave { .. }
            | Command::DeviceRemove { .. }
            | Command::DeviceTest { .. }
            | Command::RuleSave { .. }
            | Command::RuleRemove { .. }
            | Command::RuleEnable { .. }
            | Command::RuleDryRun { .. }
    )
}

/// Runs one automation command; returns the messages to send (a reply, then the `Ack`).
pub(super) async fn run(app: AppState, admin: bool, id: u32, cmd: Command) -> Vec<ServerMsg> {
    let ack = |error: Option<String>| {
        ServerMsg::Ack(Ack {
            id,
            error,
            note: None,
        })
    };
    if app.cfg.admin_token.is_some() && !admin {
        return vec![ack(Some(super::ws::NOT_PAIRED.to_owned()))];
    }
    let a = &app.automations;
    let with = |r: Result<AutomationReply, String>| match r {
        Ok(reply) => vec![ServerMsg::AutomationReply(reply), ack(None)],
        Err(e) => vec![ack(Some(e))],
    };
    match cmd {
        Command::DeviceSave { device, password } => with(
            a.save_device(device, password.map(|p| p.0))
                .map(|saved| AutomationReply::Saved { id, saved }),
        ),
        Command::DeviceRemove { id: device } => vec![ack(a.remove_device(device).err())],
        Command::DeviceTest {
            addr,
            channel,
            password,
            device,
        } => with(
            a.test_device(&addr, channel, password.map(|p| p.0), device)
                .await
                .map(|tested| AutomationReply::Tested { id, tested }),
        ),
        Command::RuleSave { rule } => with(
            a.save_rule(rule)
                .map(|saved| AutomationReply::Saved { id, saved }),
        ),
        Command::RuleRemove { id: rule } => vec![ack(a.remove_rule(rule).err())],
        Command::RuleEnable { id: rule, on } => vec![ack(a.enable_rule(rule, on).err())],
        Command::RuleDryRun { rule } => with(
            a.dry_run(&rule)
                .await
                .map(|report| AutomationReply::DryRun { id, report }),
        ),
        _ => vec![ack(Some("Not an automation command".into()))],
    }
}

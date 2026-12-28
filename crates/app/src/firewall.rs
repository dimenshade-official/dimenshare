//! Makes sure that Windows Firewall lets the iPad in, before the receiver starts.
//!
//! The installer has already seen to it, so usually nobody notices this. It is for programs
//! that were not installed, and for rules that were changed or added later.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use dimenshare_firewall::{Access, access, allow, other_firewalls, run_as_admin};
use dimenshare_ui::{Problem, Remote, Status};
use tokio::sync::mpsc;
use tokio::task::spawn_blocking;

/// The option with which the program starts itself as administrator, and the installer
/// starts it.
pub const OPTION: &str = "--allow-through-firewall";
/// How often to look whether somebody has opened the firewall in another way.
const LOOK_AGAIN: Duration = Duration::from_secs(3);

/// What the program does with [`OPTION`]. Shows nothing: whoever started it does that.
pub fn open() -> ExitCode {
    let opened = std::env::current_exe().is_ok_and(|program| allow(&program).is_ok());
    if opened {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Returns once devices can reach this program, or the user does not care. Until then, the
/// window shows what is wrong, and `answers` tells whether the user wants it to be changed.
/// Returns `false` if the program ends.
pub async fn pass(remote: &Remote, answers: &mut mpsc::UnboundedReceiver<bool>) -> bool {
    let Ok(program) = std::env::current_exe() else {
        return true;
    };
    let others = spawn_blocking(other_firewalls).await;
    if let Ok(Ok(others)) = others
        && !others.is_empty()
    {
        let names = others.join(", ");
        tracing::warn!(%names, "another firewall may block Dimenshare");
        remote.set_firewall(names);
    }

    let mut shown = None;
    loop {
        let problem = match look(program.clone()).await {
            Access::Open => {
                remote.set_status(Status::Starting);
                return true;
            }
            Access::Blocked => Problem::Firewall,
            Access::Locked => Problem::FirewallLocked,
        };
        if shown.as_ref() != Some(&problem) {
            tracing::warn!(?problem, "devices cannot reach this program");
            remote.set_status(Status::Problem(problem.clone()));
            shown = Some(problem);
        }
        tokio::select! {
            answer = answers.recv() => match answer {
                Some(true) => {
                    ask(program.clone()).await;
                    // Clicks from while Windows was asking.
                    while answers.try_recv().is_ok() {}
                }
                Some(false) => {
                    tracing::warn!("starting although devices may not reach this program");
                    remote.set_status(Status::Starting);
                    return true;
                }
                None => return false,
            },
            () = tokio::time::sleep(LOOK_AGAIN) => {}
        }
    }
}

/// If Windows does not say, there is nothing to tell the user either.
async fn look(program: PathBuf) -> Access {
    match spawn_blocking(move || access(&program)).await {
        Ok(Ok(access)) => access,
        Ok(Err(error)) => {
            tracing::warn!(%error, "cannot read the firewall's rules");
            Access::Open
        }
        Err(_) => Access::Open,
    }
}

async fn ask(program: PathBuf) {
    match spawn_blocking(move || run_as_admin(&program, OPTION)).await {
        Ok(Ok(true)) => tracing::info!("the firewall now lets devices in"),
        Ok(Ok(false)) => tracing::warn!("the firewall was not changed"),
        Ok(Err(error)) => tracing::error!(%error, "cannot ask for administrator rights"),
        Err(_) => {}
    }
}

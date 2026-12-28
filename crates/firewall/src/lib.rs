//! Finds out whether Windows Firewall lets devices on the network reach a program, and
//! changes that.
//!
//! Anyone may read the rules, but only an administrator may change them. The program
//! therefore starts itself once more with [`run_as_admin`], and that copy calls [`allow`].
//!
//! Firewalls of other makers have no common interface for this. Windows only knows their names;
//! see [`other_firewalls`].

// The firewall can only be reached through COM, which is unsafe to call.
#![allow(unsafe_code)]

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, VARIANT_BOOL, VARIANT_FALSE, VARIANT_TRUE,
};
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwProducts, INetFwRule, NET_FW_ACTION_ALLOW, NET_FW_ACTION_BLOCK,
    NET_FW_PROFILE_TYPE2, NET_FW_PROFILE2_ALL, NET_FW_PROFILE2_DOMAIN, NET_FW_PROFILE2_PRIVATE,
    NET_FW_PROFILE2_PUBLIC, NET_FW_RULE_DIR_IN, NetFwPolicy2, NetFwProducts, NetFwRule,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage, IDispatch,
};
use windows::Win32::System::Ole::IEnumVARIANT;
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{BSTR, HSTRING, Interface, PCWSTR, Result, w};

/// Name of the rule. The uninstaller removes it.
const NAME: &str = "Dimenshare";
/// Numbers of the protocols, as in IP packets. The last one means all of them.
const TCP: i32 = 6;
const UDP: i32 = 17;
const ANY: i32 = 256;

/// Whether devices can reach the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// They can, as far as Windows is concerned.
    Open,
    /// They cannot, and [`allow`] changes that.
    Blocked,
    /// They cannot, because Windows is set to ignore all rules that allow something.
    Locked,
}

/// Looks up whether devices can reach the program at this path.
pub fn access(program: &Path) -> Result<Access> {
    let policy = policy()?;
    // SAFETY: plain calls on a valid object.
    let active = unsafe { policy.CurrentProfileTypes() }?;
    let mut filtered = 0;
    for profile in [
        NET_FW_PROFILE2_DOMAIN,
        NET_FW_PROFILE2_PRIVATE,
        NET_FW_PROFILE2_PUBLIC,
    ] {
        if active & profile.0 == 0 {
            continue;
        }
        match filter(&policy, profile)? {
            Filter::None => {}
            Filter::Rules => filtered |= profile.0,
            Filter::Everything => return Ok(Access::Locked),
        }
    }
    let mut rules = Vec::new();
    for rule in rules_for(&policy, program)? {
        rules.push(Rule::read(&rule)?);
    }
    Ok(if is_open(&rules, filtered) {
        Access::Open
    } else {
        Access::Blocked
    })
}

/// Names of the firewalls of other makers that have told Windows about themselves. They filter
/// in its place or in addition, and [`access`] knows nothing of their rules.
pub fn other_firewalls() -> Result<Vec<String>> {
    // SAFETY: plain calls on valid objects. COM stays ready as in `policy`.
    unsafe {
        CoIncrementMTAUsage()?;
        let products: INetFwProducts =
            CoCreateInstance(&NetFwProducts, None, CLSCTX_INPROC_SERVER)?;
        (0..products.Count()?)
            .map(|index| Ok(text(&products.Item(index)?.DisplayName()?)))
            .collect()
    }
}

/// Lets devices on the same network reach the program at this path. Needs administrator
/// rights.
///
/// Also removes every other rule about incoming connections to this program. If somebody
/// closes Windows' own question with Cancel, Windows adds rules that block the program, and
/// those are stronger than any rule that allows it.
pub fn allow(program: &Path) -> Result<()> {
    let policy = policy()?;
    let old = rules_for(&policy, program)?;
    // SAFETY: plain calls on valid objects.
    unsafe {
        let rules = policy.Rules()?;
        let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
        rule.SetName(&NAME.into())?;
        rule.SetDescription(
            &"Lets an iPad or iPhone on the same network mirror its screen".into(),
        )?;
        rule.SetApplicationName(&path(program))?;
        rule.SetDirection(NET_FW_RULE_DIR_IN)?;
        rule.SetAction(NET_FW_ACTION_ALLOW)?;
        rule.SetProtocol(ANY)?;
        rule.SetRemoteAddresses(&"LocalSubnet".into())?;
        // Public networks as well, because Windows treats many home networks as public.
        rule.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
        rule.SetEnabled(VARIANT_TRUE)?;
        rules.Add(&rule)?;

        // Rules can only be removed by name, and rules of other programs may have the same.
        for (index, rule) in old.iter().enumerate() {
            let name = BSTR::from(format!("{NAME}, old {} {index}", std::process::id()));
            rule.SetName(&name)?;
            rules.Remove(&name)?;
        }
    }
    Ok(())
}

/// Starts the program at this path with administrator rights and waits until it has ended.
/// Windows asks the user first. Returns whether the program succeeded; `false` as well if the
/// user said no.
pub fn run_as_admin(program: &Path, arguments: &str) -> Result<bool> {
    let (file, arguments) = (HSTRING::from(program.as_os_str()), HSTRING::from(arguments));
    let mut start = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: the strings outlive the calls, and the process handle is closed once, here.
    unsafe {
        if let Err(error) = ShellExecuteExW(&mut start) {
            let refused = error.code() == ERROR_CANCELLED.to_hresult();
            return if refused { Ok(false) } else { Err(error) };
        }
        WaitForSingleObject(start.hProcess, INFINITE);
        let mut code = 1;
        let result = GetExitCodeProcess(start.hProcess, &mut code);
        let _ = CloseHandle(start.hProcess);
        result.map(|()| code == 0)
    }
}

/// What the firewall does with incoming connections on one kind of network.
enum Filter {
    /// Lets them pass.
    None,
    /// Blocks them unless a rule allows them.
    Rules,
    /// Blocks them whatever the rules say.
    Everything,
}

fn filter(policy: &INetFwPolicy2, profile: NET_FW_PROFILE_TYPE2) -> Result<Filter> {
    // SAFETY: plain calls on a valid object.
    unsafe {
        Ok(if !is_true(policy.get_FirewallEnabled(profile)?) {
            Filter::None
        } else if is_true(policy.get_BlockAllInboundTraffic(profile)?) {
            Filter::Everything
        } else if policy.get_DefaultInboundAction(profile)? == NET_FW_ACTION_BLOCK {
            Filter::Rules
        } else {
            Filter::None
        })
    }
}

/// The parts of a rule that matter here.
#[derive(Debug, Clone, Copy)]
struct Rule {
    allows: bool,
    protocol: i32,
    /// The kinds of networks on which it applies, one bit for each.
    profiles: i32,
    /// Applies only to some ports or to some devices.
    limited: bool,
}

impl Rule {
    fn read(rule: &INetFwRule) -> Result<Self> {
        // SAFETY: plain calls on a valid object.
        unsafe {
            let protocol = rule.Protocol()?;
            // Rules for all protocols have no ports.
            let ports = text(&rule.LocalPorts().unwrap_or_default());
            let devices = text(&rule.RemoteAddresses()?);
            Ok(Self {
                allows: rule.Action()? == NET_FW_ACTION_ALLOW,
                protocol,
                profiles: rule.Profiles()?,
                limited: !matches!(ports.as_str(), "" | "*")
                    || !(devices.is_empty()
                        || devices == "*"
                        || devices.eq_ignore_ascii_case("LocalSubnet")),
            })
        }
    }

    fn covers(&self, protocol: i32) -> bool {
        !self.limited && (self.protocol == ANY || self.protocol == protocol)
    }
}

/// Whether `rules` let devices reach the program by TCP and UDP on all networks in
/// `filtered`, where only rules open the firewall.
fn is_open(rules: &[Rule], filtered: i32) -> bool {
    // On one of these a rule that blocks wins over one that allows. Where the firewall lets
    // everything pass, such a rule is rare enough to be left to the user.
    let networks = (0..i32::BITS - 1)
        .map(|bit| 1 << bit)
        .filter(|network| filtered & network != 0);
    networks.into_iter().all(|network| {
        [TCP, UDP].into_iter().all(|protocol| {
            let mut fitting = rules
                .iter()
                .filter(|rule| rule.profiles & network != 0 && rule.covers(protocol))
                .peekable();
            fitting.peek().is_some() && fitting.all(|rule| rule.allows)
        })
    })
}

fn policy() -> Result<INetFwPolicy2> {
    // SAFETY: plain calls. COM stays ready until the program ends, which is what
    // `CoIncrementMTAUsage` is for.
    unsafe {
        CoIncrementMTAUsage()?;
        CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)
    }
}

/// The active rules about incoming connections to this program.
fn rules_for(policy: &INetFwPolicy2, program: &Path) -> Result<Vec<INetFwRule>> {
    let program = text(&path(program)).to_lowercase();
    let mut found = Vec::new();
    // SAFETY: plain calls on valid objects. `Next` fills in at most the one place it is given.
    unsafe {
        let rules: IEnumVARIANT = policy.Rules()?._NewEnum()?.cast()?;
        loop {
            let mut item = [VARIANT::default()];
            let mut count = 0;
            rules.Next(&mut item, &mut count).ok()?;
            if count == 0 {
                return Ok(found);
            }
            let rule: INetFwRule = IDispatch::try_from(&item[0])?.cast()?;
            // Rules that are not about a program have no name here.
            let name = text(&rule.ApplicationName().unwrap_or_default());
            if name.to_lowercase() == program
                && rule.Direction()? == NET_FW_RULE_DIR_IN
                && is_true(rule.Enabled()?)
            {
                found.push(rule);
            }
        }
    }
}

fn path(program: &Path) -> BSTR {
    let wide: Vec<u16> = program.as_os_str().encode_wide().collect();
    BSTR::from_wide(&wide)
}

fn text(string: &BSTR) -> String {
    String::from_utf16_lossy(string)
}

fn is_true(value: VARIANT_BOOL) -> bool {
    value != VARIANT_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIVATE: i32 = NET_FW_PROFILE2_PRIVATE.0;
    const PUBLIC: i32 = NET_FW_PROFILE2_PUBLIC.0;

    fn rule(allows: bool, protocol: i32, profiles: i32) -> Rule {
        Rule {
            allows,
            protocol,
            profiles,
            limited: false,
        }
    }

    #[test]
    fn the_rule_of_the_installer_opens_every_network() {
        let rules = [rule(true, ANY, NET_FW_PROFILE2_ALL.0)];
        assert!(is_open(&rules, PRIVATE));
        assert!(is_open(&rules, PRIVATE | PUBLIC));
    }

    #[test]
    fn without_a_rule_only_an_open_firewall_lets_devices_in() {
        assert!(!is_open(&[], PUBLIC));
        assert!(is_open(&[], 0));
    }

    #[test]
    fn answers_to_windows_count_only_for_their_kind_of_network() {
        let rules = [rule(true, TCP, PRIVATE), rule(true, UDP, PRIVATE)];
        assert!(is_open(&rules, PRIVATE));
        assert!(!is_open(&rules, PUBLIC));
        assert!(!is_open(&rules, PRIVATE | PUBLIC));
        // Pictures come by TCP, but without UDP the iPad does not find the PC.
        assert!(!is_open(&rules[..1], PRIVATE));
    }

    #[test]
    fn rules_that_block_are_stronger() {
        let cancelled = [
            rule(true, ANY, NET_FW_PROFILE2_ALL.0),
            rule(false, TCP, PUBLIC),
        ];
        assert!(!is_open(&cancelled, PUBLIC));
        assert!(is_open(&cancelled, PRIVATE));
    }

    #[test]
    fn rules_for_some_ports_or_devices_do_not_count() {
        let mut some = rule(true, ANY, PUBLIC);
        some.limited = true;
        assert!(!is_open(&[some], PUBLIC));
        some.allows = false;
        assert!(is_open(&[rule(true, ANY, PUBLIC), some], PUBLIC));
    }

    /// Only reads. What the answer is depends on the PC, except that nobody has made rules
    /// for a program that does not exist.
    #[test]
    fn reads_the_firewall_of_this_pc() {
        let nothing = Path::new(r"C:\does not exist\dimenshare.exe");
        assert!(rules_for(&policy().unwrap(), nothing).unwrap().is_empty());
        access(nothing).unwrap();
    }

    /// Prints the answer for the program in DIMENSHARE_PROGRAM.
    #[test]
    #[ignore = "for looking at, not a test; needs a path in DIMENSHARE_PROGRAM"]
    fn show() {
        let program = std::env::var_os("DIMENSHARE_PROGRAM").unwrap();
        let start = std::time::Instant::now();
        println!("{:?}", access(Path::new(&program)).unwrap());
        println!("took {:.0?}", start.elapsed());
        println!("others: {:?}", other_firewalls().unwrap());
        for rule in rules_for(&policy().unwrap(), Path::new(&program)).unwrap() {
            println!("{:?}", Rule::read(&rule).unwrap());
        }
    }
}

//! What a member tells its bosses of its machine in its hello (#2311, #886): whether the
//! machine is company-managed, and the Microsoft Dev Box it is, each as the member found it out
//! or as its owner set it (`proofkin agent device`, `proofkin agent devbox`). Its bosses keep
//! them with the member (see [`crate::trust::TrustStore::devices`]): a hello that tells
//! neither, as an older peer's, leaves the member unknown and with no Dev Box.
//!
//! A machine is managed when it is Entra joined, domain joined or enrolled in mobile device
//! management (MDM). The agent finds that out as it starts: on Windows from `dsregcmd /status`
//! and, for a machine that isn't joined, the MDM enrollments Windows keeps; on macOS from
//! `profiles status -type enrollment`. Elsewhere, or when the command fails or says nothing this
//! module can read, it is unknown. A Windows machine that is only Entra registered (a work
//! account added to it) is unknown too unless Windows lists an MDM enrollment of it: dsregcmd
//! names the account's MDM whenever its tenant sets one up, enrolled or not. Its owner's setting
//! wins over what it finds out.
//!
//! A Dev Box doesn't say on the machine which dev center, project and name its dev center knows
//! it by, so only its owner's setting names it.

use std::fmt;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

/// How long the command that tells whether the machine is managed may take.
const PROBE_WAIT: Duration = Duration::from_secs(10);

/// Whether this machine is managed as it was found out when its agent, or a command that clones
/// a repository, started (see [`remember_found`]): for the profiles on it that set nothing.
static FOUND: OnceLock<Management> = OnceLock::new();

/// Keeps `management` as what this machine was found to be (see [`detect`]), for
/// [`management_of`]: the first time only, as a machine stays what it is while a process runs.
pub fn remember_found(management: Management) {
    let _ = FOUND.set(management);
}

/// Whether this machine is company-managed for `profile`'s work (#2311): as its owner set it
/// (see [`crate::profile::Profile::machine_settings`], read again, so a change counts at once),
/// else as it was found to be ([`remember_found`]); unknown when nothing found it out. Fails
/// when what its owner set can't be read.
pub fn management_of(profile: &crate::profile::Profile) -> Result<Management> {
    let set = profile.reload()?.machine_settings()?.device;
    Ok(set.unwrap_or_else(|| FOUND.get().copied().unwrap_or_default()))
}

/// Whether a machine is company-managed (#2311).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Management {
    /// Company-managed: Entra joined, domain joined or enrolled in mobile device management.
    Managed,
    /// A personal machine: none of those.
    Personal,
    /// Not known: its agent couldn't tell and its owner didn't say, or it is an older peer (or a
    /// newer one named something this release doesn't know).
    #[default]
    #[serde(other)]
    #[value(skip)]
    Unknown,
}

impl Management {
    /// In words: "managed", "personal" or "unknown".
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::Personal => "personal",
            Self::Unknown => "unknown",
        }
    }
}

/// How a member knows a fact of its machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Its agent found it out on the machine.
    Found,
    /// Its owner set it, which wins over what its agent finds out.
    Set,
}

/// Whether a member's machine is company-managed, and how it knows (#2311).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceFact {
    pub management: Management,
    pub source: Source,
}

/// A Microsoft Dev Box, by the names its dev center knows it by (#886).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevBox {
    /// The dev center it is in.
    pub dev_center: String,
    /// Its project in that dev center.
    pub project: String,
    /// Its own name in that project.
    pub name: String,
}

impl DevBox {
    /// The Dev Box with these names, trimmed. Each is 3 to 63 letters, digits, `-`, `_` or `.`,
    /// starting with a letter or a digit, as Dev Box names are; refused otherwise, saying which.
    pub fn new(dev_center: &str, project: &str, name: &str) -> Result<Self> {
        let devbox = Self {
            dev_center: dev_center.trim().to_owned(),
            project: project.trim().to_owned(),
            name: name.trim().to_owned(),
        };
        for (what, value) in [
            ("dev center", &devbox.dev_center),
            ("project", &devbox.project),
            ("Dev Box name", &devbox.name),
        ] {
            if !is_name(value) {
                bail!(
                    "{what} {value:?} isn't one: use 3 to 63 letters, digits, -, _ or ., \
                     starting with a letter or a digit"
                );
            }
        }
        Ok(devbox)
    }

    /// Whether each of its names is one, as [`Self::new`] says: a peer's hello may tell anything.
    pub fn is_valid(&self) -> bool {
        [&self.dev_center, &self.project, &self.name]
            .into_iter()
            .all(|name| is_name(name))
    }
}

impl fmt::Display for DevBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} in project {} of dev center {}",
            self.name, self.project, self.dev_center
        )
    }
}

fn is_name(text: &str) -> bool {
    (3..=63).contains(&text.len())
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The Microsoft Dev Box a member's machine is, and how it knows (#886).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevBoxFact {
    #[serde(flatten)]
    pub devbox: DevBox,
    pub source: Source,
}

/// What an owner set of their machine (see [`crate::profile::Profile::machine_settings`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    /// Whether it is company-managed (`proofkin agent device`).
    pub device: Option<Management>,
    /// The Dev Box it is (`proofkin agent devbox`).
    pub devbox: Option<DevBox>,
}

/// What a member tells its bosses of its machine in its hello, and what they keep of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    /// Whether it is company-managed, and how it knows; none: unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceFact>,
    /// The Microsoft Dev Box it is, and how it knows; none: it isn't one, or doesn't know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devbox: Option<DevBoxFact>,
}

impl Facts {
    /// What the agent of an owner who set `settings` tells: each fact as set, else whether the
    /// machine is managed as `detected` says, found out (none while it is unknown).
    pub fn of(settings: &Settings, detected: Management) -> Self {
        let device = match settings.device {
            Some(management) if management != Management::Unknown => Some(DeviceFact {
                management,
                source: Source::Set,
            }),
            _ => Some(DeviceFact {
                management: detected,
                source: Source::Found,
            }),
        };
        let devbox = settings.devbox.clone().map(|devbox| DevBoxFact {
            devbox,
            source: Source::Set,
        });
        Self { device, devbox }.cleaned()
    }

    /// Whether it is company-managed: unknown when it didn't say.
    pub fn management(&self) -> Management {
        self.device.map_or(Management::Unknown, |d| d.management)
    }

    /// The Dev Box it is, if it said.
    pub fn devbox(&self) -> Option<&DevBox> {
        self.devbox.as_ref().map(|d| &d.devbox)
    }

    /// These facts without those that tell nothing: an unknown management, and a Dev Box whose
    /// names aren't ones.
    pub fn cleaned(mut self) -> Self {
        self.device = self.device.filter(|d| d.management != Management::Unknown);
        self.devbox = self.devbox.filter(|d| d.devbox.is_valid());
        self
    }

    pub fn is_empty(&self) -> bool {
        self.device.is_none() && self.devbox.is_none()
    }
}

/// The command that tells whether a machine on `os` (as Rust names it) is managed: none
/// elsewhere than Windows and macOS.
fn probe(os: &str) -> Option<(&'static str, &'static [&'static str])> {
    match os {
        "windows" => Some(("dsregcmd", &["/status"])),
        "macos" => Some(("profiles", &["status", "-type", "enrollment"])),
        _ => None,
    }
}

/// The command that lists the MDM enrollments Windows keeps (see [`mdm_enrolled`]).
const ENROLLMENTS: (&str, &[&str]) = (
    "reg",
    &["query", r"HKLM\SOFTWARE\Microsoft\Enrollments", "/s"],
);

/// The command this machine's agent finds out with whether it is managed, as typed
/// (`dsregcmd /status`): none where it can't.
pub fn probe_command() -> Option<String> {
    probe(std::env::consts::OS).map(typed)
}

/// A command as typed, from its program and arguments.
fn typed((program, args): (&str, &[&str])) -> String {
    format!("{program} {}", args.join(" "))
}

/// Whether a machine on `os` is managed, as `output` says, its probe's output, with on Windows
/// the MDM enrollments it keeps (`enrollments`, see [`from_windows`]): unknown elsewhere than
/// Windows and macOS. Fails for a Windows machine that is only Entra registered, saying why.
fn judge(os: &str, output: &str, enrollments: Option<&str>) -> Result<Management> {
    match os {
        "windows" => from_windows(output, enrollments),
        "macos" => Ok(from_profiles(output)),
        _ => Ok(Management::Unknown),
    }
}

/// Finds out whether this machine is company-managed, from `dsregcmd /status` on Windows, with
/// the MDM enrollments Windows keeps when it says the machine isn't joined, and from
/// `profiles status -type enrollment` on macOS: unknown elsewhere, and when the command says
/// nothing this can read. Fails when the command can't run, fails or takes over 10 seconds, and
/// for a Windows machine that is only Entra registered, which tells nothing of it (see
/// [`from_windows`]).
pub async fn detect() -> Result<Management> {
    let os = std::env::consts::OS;
    let Some(probe) = probe(os) else {
        return Ok(Management::Unknown);
    };
    let output = run_probe(probe).await?;
    // Only the MDM enrollments Windows keeps tell more of a machine that isn't joined. Without
    // them it is judged by dsregcmd alone.
    let enrollments = match os {
        "windows" if joined(&output) != Dsreg::Joined => run_probe(ENROLLMENTS).await.ok(),
        _ => None,
    };
    judge(os, &output, enrollments.as_deref())
}

/// What command `(program, args)` writes, once it succeeds within [`PROBE_WAIT`]: fails when
/// it can't run, fails or takes longer.
async fn run_probe((program, args): (&str, &[&str])) -> Result<String> {
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let command_text = typed((program, args));
    let output = tokio::time::timeout(PROBE_WAIT, command.output())
        .await
        .map_err(|_| {
            anyhow!(
                "{command_text} didn't answer within {} s",
                PROBE_WAIT.as_secs()
            )
        })?
        .with_context(|| format!("running {command_text}"))?;
    if !output.status.success() {
        bail!(
            "{command_text} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What finding out whether this machine is company-managed gave (`detected`, see [`detect`]),
/// in words, with `probe` the command that ran ([`probe_command`]): what that command says
/// ("dsregcmd /status says managed"), that it says nothing this can read, that the agent finds
/// it out only on Windows and macOS, or why it failed. As `proofkin agent device` and
/// `proofkin doctor` say it.
pub fn detected_words(detected: &Result<Management>, probe: Option<&str>) -> String {
    match (detected, probe) {
        (Ok(Management::Unknown), Some(probe)) => format!("{probe} says nothing it can read"),
        (Ok(Management::Unknown), None) => {
            "the agent finds it out only on Windows and macOS".to_owned()
        }
        (Ok(management), probe) => format!(
            "{} says {}",
            probe.unwrap_or("the machine"),
            management.as_str()
        ),
        (Err(error), _) => format!("{error:#}"),
    }
}

/// What `dsregcmd /status` says of a Windows machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dsreg {
    /// Entra joined (`AzureAdJoined`) or domain joined (`DomainJoined`).
    Joined,
    /// Neither, but Entra registered (`WorkplaceJoined`): a work account was added to it.
    Registered,
    /// None of those.
    Neither,
    /// It says neither whether it is Entra joined nor whether it is domain joined.
    Unreadable,
}

/// What `dsregcmd /status` (`output`) says of the machine.
fn joined(output: &str) -> Dsreg {
    let (mut entra, mut domain, mut registered) = (None, None, false);
    for line in output.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let yes = value.trim().eq_ignore_ascii_case("yes");
        match key.trim() {
            key if key.eq_ignore_ascii_case("AzureAdJoined") => entra = Some(yes),
            key if key.eq_ignore_ascii_case("DomainJoined") => domain = Some(yes),
            key if key.eq_ignore_ascii_case("WorkplaceJoined") => registered |= yes,
            _ => {}
        }
    }
    match (entra, domain) {
        (None, None) => Dsreg::Unreadable,
        (Some(true), _) | (_, Some(true)) => Dsreg::Joined,
        _ if registered => Dsreg::Registered,
        _ => Dsreg::Neither,
    }
}

/// Whether a Windows machine is company-managed, as `dsregcmd /status` (`dsregcmd`) and the MDM
/// enrollments Windows keeps (`enrollments`, as [`mdm_enrolled`] reads them; none when they
/// couldn't be read) say: managed when it is Entra joined, domain joined or enrolled in MDM;
/// personal when it is none of those, nor Entra registered. Unknown when dsregcmd says nothing
/// this can read. A machine only Entra registered fails, saying why: whether its work account
/// enrolled it in its tenant's MDM is for its owner to say, as dsregcmd names that MDM
/// (`WorkplaceMdmUrl`) whether it enrolled the machine or not.
pub fn from_windows(dsregcmd: &str, enrollments: Option<&str>) -> Result<Management> {
    let joined = joined(dsregcmd);
    if joined == Dsreg::Joined || enrollments.is_some_and(mdm_enrolled) {
        return Ok(Management::Managed);
    }
    match joined {
        Dsreg::Registered => bail!(
            "dsregcmd /status says this machine is only Entra registered (a work account was \
             added to it), and Windows lists no MDM enrollment of it: that doesn't tell whether \
             it is company-managed"
        ),
        Dsreg::Neither => Ok(Management::Personal),
        Dsreg::Joined | Dsreg::Unreadable => Ok(Management::Unknown),
    }
}

/// Whether `reg query HKLM\SOFTWARE\Microsoft\Enrollments /s` (`listing`) lists an MDM
/// enrollment of the machine: an enrollment (a key right under Enrollments) that an MDM's
/// server made, as it names its provider (`ProviderID`, such as Intune's `MS DM Server`) and
/// the discovery service it enrolled through (`DiscoveryServiceFullURL`), and that is enrolled
/// (`EnrollmentState` 1). The enrollments Windows makes for itself name no such service, and
/// don't count.
pub fn mdm_enrolled(listing: &str) -> bool {
    const KEY: &str = r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Enrollments\";
    /// What an enrollment's key holds of what counts.
    #[derive(Default)]
    struct Enrollment {
        provider: bool,
        discovery: bool,
        enrolled: bool,
    }
    let mut enrolled = false;
    let mut current: Option<Enrollment> = None;
    for line in listing.lines() {
        let line = line.trim_end();
        if line.starts_with("HKEY_") {
            enrolled |= current
                .take()
                .is_some_and(|e| e.provider && e.discovery && e.enrolled);
            // Only the enrollments themselves, not their subkeys nor the keys beside them.
            let below = line
                .get(..KEY.len())
                .filter(|prefix| prefix.eq_ignore_ascii_case(KEY))
                .map(|_| &line[KEY.len()..]);
            current = below
                .filter(|name| !name.is_empty() && !name.contains('\\'))
                .map(|_| Enrollment::default());
            continue;
        }
        let Some(enrollment) = current.as_mut() else {
            continue;
        };
        // A value: its name, type and data, four spaces apart.
        let mut parts = line.trim_start().splitn(3, "    ");
        let (Some(name), Some(kind)) = (parts.next(), parts.next()) else {
            continue;
        };
        if !kind.starts_with("REG_") {
            continue;
        }
        let data = parts.next().unwrap_or_default().trim();
        match name {
            "ProviderID" => enrollment.provider = !data.is_empty(),
            "DiscoveryServiceFullURL" => enrollment.discovery = !data.is_empty(),
            "EnrollmentState" => enrollment.enrolled = data == "0x1",
            _ => {}
        }
    }
    enrolled || current.is_some_and(|e| e.provider && e.discovery && e.enrolled)
}

/// Whether `profiles status -type enrollment` says the Mac is enrolled in MDM (`MDM enrollment:
/// Yes`, user approved or not). Unknown when it doesn't say.
pub fn from_profiles(output: &str) -> Management {
    let Some(value) = output.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case("MDM enrollment")
            .then(|| value.trim().to_ascii_lowercase())
    }) else {
        return Management::Unknown;
    };
    if value.starts_with("yes") {
        Management::Managed
    } else if value.starts_with("no") {
        Management::Personal
    } else {
        Management::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `dsregcmd /status` on a machine joined to Entra ID, its tenant setting no MDM.
    const ENTRA_JOINED: &str = "\
+----------------------------------------------------------------------+
| Device State                                                         |
+----------------------------------------------------------------------+

             AzureAdJoined : YES
          EnterpriseJoined : NO
              DomainJoined : NO
               Device Name : CPC-alice-0A1B2

+----------------------------------------------------------------------+
| Tenant Details                                                       |
+----------------------------------------------------------------------+

                TenantName : Contoso
                  TenantId : 00000000-0000-0000-0000-000000000000
               AuthCodeUrl : https://login.microsoftonline.com/00000000-0000-0000-0000-000000000000/oauth2/authorize
                    MdmUrl :
                 MdmTouUrl :

+----------------------------------------------------------------------+
| User State                                                           |
+----------------------------------------------------------------------+

                    NgcSet : YES
           WorkplaceJoined : NO
";

    /// `dsregcmd /status` on a machine joined to an Active Directory domain only.
    const DOMAIN_JOINED: &str = "\
+----------------------------------------------------------------------+
| Device State                                                         |
+----------------------------------------------------------------------+

             AzureAdJoined : NO
          EnterpriseJoined : NO
              DomainJoined : YES
                DomainName : CONTOSO
               Device Name : DESKTOP-0A1B2C3

+----------------------------------------------------------------------+
| User State                                                           |
+----------------------------------------------------------------------+

                    NgcSet : NO
           WorkplaceJoined : NO
";

    /// `dsregcmd /status` on a personal machine with a work account, Entra registered, whose
    /// tenant names `mdm` as its MDM, which may or may not have enrolled the machine.
    fn registered(mdm: &str) -> String {
        format!(
            "\
+----------------------------------------------------------------------+
| Device State                                                         |
+----------------------------------------------------------------------+

             AzureAdJoined : NO
          EnterpriseJoined : NO
              DomainJoined : NO
               Device Name : ALICE-LAPTOP

+----------------------------------------------------------------------+
| User State                                                           |
+----------------------------------------------------------------------+

                    NgcSet : NO
           WorkplaceJoined : YES
             WamDefaultSet : NO

+----------------------------------------------------------------------+
| Work Account 1                                                       |
+----------------------------------------------------------------------+

         WorkplaceDeviceId : 00000000-0000-0000-0000-000000000000
       WorkplaceTenantName : Contoso
           WorkplaceMdmUrl : {mdm}
      WorkplaceSettingsUrl :
"
        )
    }

    /// `dsregcmd /status` on a machine neither joined nor registered.
    const NOT_JOINED: &str = "\
+----------------------------------------------------------------------+
| Device State                                                         |
+----------------------------------------------------------------------+

             AzureAdJoined : NO
          EnterpriseJoined : NO
              DomainJoined : NO
               Device Name : ALICE-PC

+----------------------------------------------------------------------+
| User State                                                           |
+----------------------------------------------------------------------+

                    NgcSet : NO
           WorkplaceJoined : NO
             WamDefaultSet : NO
";

    const MDM_URL: &str = "https://enrollment.manage.microsoft.com/enrollmentserver/discovery.svc";

    /// What `reg query HKLM\SOFTWARE\Microsoft\Enrollments /s` lists on a machine Intune
    /// enrolled (`MS DM Server`, through its discovery service), beside one of the enrollments
    /// Windows makes for itself, and the keys under them and beside them.
    const ENROLLED: &str = r"
HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Enrollments
    ExternallyManaged    REG_DWORD    0x0

HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Enrollments\0A14CA35-B139-45B4-92FD-B020AD405607
    EnrollmentState    REG_DWORD    0x1
    EnrollmentType    REG_DWORD    0x6
    UPN    REG_SZ    alice@contoso.com
    DiscoveryServiceFullURL    REG_SZ    https://enrollment.manage.microsoft.com/enrollmentserver/discovery.svc
    ProviderID    REG_SZ    MS DM Server

HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Enrollments\0A14CA35-B139-45B4-92FD-B020AD405607\DMClient\MS DM Server
    EntDMID    REG_SZ    00000000-0000-0000-0000-000000000000

HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Enrollments\E17005D5-A50E-4E57-BE94-1D4FA69C6F93
    EnrollmentState    REG_DWORD    0x1
    EnrollmentType    REG_DWORD    0x1c
    ProviderID    REG_SZ    Local Authority

HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Enrollments\Status\0A14CA35-B139-45B4-92FD-B020AD405607
";

    /// What it lists on a machine no MDM enrolled: only enrollments Windows makes for itself,
    /// which name no discovery service, and an MDM's enrollment that never finished.
    fn not_enrolled() -> String {
        let windows_own = r"
HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Enrollments\18DCFFD4-37D6-4BC6-87E0-4266FDBB8E49
    EnrollmentState    REG_DWORD    0x1
    EnrollmentType    REG_DWORD    0x1

HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Enrollments\Context
";
        let unfinished = ENROLLED.replace(
            "EnrollmentState    REG_DWORD    0x1\n    EnrollmentType    REG_DWORD    0x6",
            "EnrollmentState    REG_DWORD    0x0\n    EnrollmentType    REG_DWORD    0x6",
        );
        assert_ne!(unfinished, ENROLLED);
        format!("{unfinished}{windows_own}")
    }

    /// A Windows machine joined to Entra ID, or to a domain, is managed, whether its tenant sets
    /// an MDM or not.
    #[test]
    fn dsregcmd_joined_is_managed() {
        for joined in [ENTRA_JOINED, DOMAIN_JOINED] {
            assert_eq!(from_windows(joined, None).unwrap(), Management::Managed);
        }
        let windows_lines = ENTRA_JOINED.replace('\n', "\r\n");
        assert_eq!(
            judge("windows", &windows_lines, None).unwrap(),
            Management::Managed
        );
    }

    /// A Windows machine that is neither joined to Entra ID nor to a domain is managed once
    /// Windows lists its MDM enrollment, as the MDM's server made it: one a work account
    /// registered with Entra ID, and one enrolled in device management only.
    #[test]
    fn dsregcmd_mdm_enrolled_is_managed() {
        assert!(mdm_enrolled(ENROLLED));
        assert!(mdm_enrolled(&ENROLLED.replace('\n', "\r\n")));
        for dsregcmd in [registered(MDM_URL), NOT_JOINED.to_owned()] {
            assert_eq!(
                judge("windows", &dsregcmd, Some(ENROLLED)).unwrap(),
                Management::Managed
            );
        }
    }

    /// A Windows machine that is only Entra registered (a work account added to it) isn't known
    /// to be managed unless Windows lists an MDM enrollment of it, though dsregcmd names its
    /// tenant's MDM (#2311): a tenant that enrolls automatically names it for a machine whose
    /// owner didn't let it enroll. So its owner says what it is, and why is told.
    #[test]
    fn dsregcmd_registered_alone_is_unknown() {
        assert!(!mdm_enrolled(&not_enrolled()));
        for mdm in [MDM_URL, ""] {
            for enrollments in [None, Some(not_enrolled())] {
                let refused = from_windows(&registered(mdm), enrollments.as_deref()).unwrap_err();
                assert_eq!(
                    detected_words(&Err(refused), Some("dsregcmd /status")),
                    "dsregcmd /status says this machine is only Entra registered (a work account \
                     was added to it), and Windows lists no MDM enrollment of it: that doesn't \
                     tell whether it is company-managed"
                );
            }
        }
    }

    /// A Windows machine neither joined, registered nor enrolled is personal.
    #[test]
    fn dsregcmd_not_joined_is_personal() {
        for enrollments in [None, Some(not_enrolled())] {
            assert_eq!(
                from_windows(NOT_JOINED, enrollments.as_deref()).unwrap(),
                Management::Personal
            );
        }
    }

    /// A Mac enrolled in mobile device management is managed, its enrollment approved by its
    /// user or not, and whether Apple's automated enrollment (DEP) enrolled it or not.
    #[test]
    fn profiles_enrolled_is_managed() {
        for output in [
            "Enrolled via DEP: Yes\nMDM enrollment: Yes (User Approved)\nMDM server: \
             https://mdm.contoso.example/mdm/server\n",
            "Enrolled via DEP: No\nMDM enrollment: Yes\n",
        ] {
            assert_eq!(from_profiles(output), Management::Managed, "{output}");
            assert_eq!(
                judge("macos", output, None).unwrap(),
                Management::Managed,
                "{output}"
            );
        }
    }

    /// A Mac not enrolled in mobile device management is personal.
    #[test]
    fn profiles_not_enrolled_is_personal() {
        let output = "Enrolled via DEP: No\nMDM enrollment: No\n";
        assert_eq!(from_profiles(output), Management::Personal);
        assert_eq!(judge("macos", output, None).unwrap(), Management::Personal);
    }

    /// Elsewhere than Windows and macOS nothing tells whether the machine is managed, so no
    /// command runs and it is unknown; so is it where the command's output says nothing this can
    /// read. An unknown machine tells its bosses nothing of it.
    #[test]
    fn device_unknown_elsewhere() {
        for os in ["linux", "freebsd", "android"] {
            assert_eq!(probe(os), None, "{os}");
            assert_eq!(
                judge(os, ENTRA_JOINED, Some(ENROLLED)).unwrap(),
                Management::Unknown,
                "{os}"
            );
        }
        assert_eq!(probe("windows"), Some(("dsregcmd", &["/status"][..])));
        assert_eq!(
            probe("macos"),
            Some(("profiles", &["status", "-type", "enrollment"][..]))
        );
        for unreadable in ["", "Access is denied.", "AzureAdPrt : YES\n"] {
            assert_eq!(
                judge("windows", unreadable, None).unwrap(),
                Management::Unknown
            );
        }
        for unreadable in [
            "",
            "profiles: an error occurred\n",
            "MDM enrollment: maybe\n",
        ] {
            assert_eq!(
                judge("macos", unreadable, None).unwrap(),
                Management::Unknown
            );
        }
        assert_eq!(
            Facts::of(&Settings::default(), Management::Unknown),
            Facts::default()
        );
    }

    /// What the owner set wins over what the agent finds out, both ways, also where it can't find
    /// it out; without a setting, what it finds out counts. A digital worker, which runs on its
    /// owner's machine, takes its owner's setting unless it has one of its own; the setting
    /// cleared, the agent finds it out again.
    #[test]
    fn device_setting_wins_over_detection() {
        let told = |settings: &Settings, detected| Facts::of(settings, detected).device;
        let set = |management| DeviceFact {
            management,
            source: Source::Set,
        };
        let personal = Settings {
            device: Some(Management::Personal),
            devbox: None,
        };
        let managed = Settings {
            device: Some(Management::Managed),
            devbox: None,
        };
        assert_eq!(
            told(&personal, Management::Managed),
            Some(set(Management::Personal))
        );
        assert_eq!(
            told(&managed, Management::Personal),
            Some(set(Management::Managed))
        );
        assert_eq!(
            told(&managed, Management::Unknown),
            Some(set(Management::Managed))
        );
        assert_eq!(
            told(&Settings::default(), Management::Managed),
            Some(DeviceFact {
                management: Management::Managed,
                source: Source::Found,
            })
        );

        let home = tempfile::tempdir().unwrap();
        let owner = crate::profile::Profile::open_in(home.path(), "alice").unwrap();
        owner.set_device(Some(Management::Personal)).unwrap();
        let mut worker = crate::profile::Profile::open_in(home.path(), "tester").unwrap();
        worker.config.owner = Some("alice".into());
        worker.save().unwrap();
        let settings = |name| {
            crate::profile::Profile::open_in(home.path(), name)
                .unwrap()
                .machine_settings()
                .unwrap()
        };
        assert_eq!(
            told(&settings("tester"), Management::Managed),
            Some(set(Management::Personal))
        );
        worker.set_device(Some(Management::Managed)).unwrap();
        assert_eq!(
            told(&settings("tester"), Management::Personal),
            Some(set(Management::Managed))
        );
        owner.set_device(None).unwrap();
        assert_eq!(
            told(&settings("alice"), Management::Managed),
            Some(DeviceFact {
                management: Management::Managed,
                source: Source::Found,
            })
        );
    }
}

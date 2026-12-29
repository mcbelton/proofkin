use super::*;
use proofkin::device::{DevBox, Facts, Management};

/// What this agent tells its bosses of its machine in its hello (#2311, #886): what its owner
/// set, and where they set nothing, whether it is managed as the agent finds out, which it also
/// keeps for the clones of work repositories (see [`proofkin::device::remember_found`]). When
/// the command that tells fails, or what its owner set can't be read, the machine is unknown,
/// and why is said on stderr.
pub(super) async fn machine_facts(profile: Profile) -> Facts {
    let settings = match profile.machine_settings() {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!(
                "could not read what this machine's owner set of it, so its bosses hear it is \
                 unknown: {error:#}"
            );
            return Facts::default();
        }
    };
    let detected = match settings.device {
        // Its owner's setting wins: there is nothing to find out.
        Some(_) => Management::Unknown,
        None => {
            let found = proofkin::device::detect().await.unwrap_or_else(|error| {
                eprintln!(
                    "could not tell whether this machine is company-managed, so its bosses hear \
                     it is unknown (set it with proofkin agent device): {error:#}"
                );
                Management::Unknown
            });
            proofkin::device::remember_found(found);
            found
        }
    };
    Facts::of(&settings, detected)
}

/// Finds out whether this machine is company-managed, as the agent does when it starts, for a
/// command that may clone a work repository for `profile` or its digital workers, or read the
/// boss's copy of one (#2311, #4421): only when `profile` and its owner set nothing of it (see
/// [`proofkin::device::management_of`]). When the command that tells fails, the machine is
/// unknown, and why is said on stderr.
pub(super) async fn find_out(profile: &Profile) {
    if matches!(profile.machine_settings(), Ok(settings) if settings.device.is_some()) {
        return;
    }
    let found = proofkin::device::detect().await.unwrap_or_else(|error| {
        eprintln!(
            "could not tell whether this machine is company-managed, so a work repository isn't \
             cloned here (set it with proofkin agent device): {error:#}"
        );
        Management::Unknown
    });
    proofkin::device::remember_found(found);
}

/// `proofkin agent device`: sets whether this machine is company-managed to `setting`, or with
/// `clear` forgets that setting, then says what its agent tells its bosses.
pub(super) async fn run_device(
    setting: Option<Management>,
    clear: bool,
    profile: &ProfileArg,
) -> Result<()> {
    let profile = Profile::open(&profile.name)?;
    let changed = setting.is_some() || clear;
    if changed {
        profile.set_device(setting)?;
    }
    let settings = profile.reload()?.machine_settings()?;
    let detected = proofkin::device::detect().await;
    let probe = proofkin::device::probe_command();
    // What the agent finds out, in words.
    let found = proofkin::device::detected_words(&detected, probe.as_deref());
    let name = &profile.name;
    let said = match (settings.device, &detected) {
        (Some(management), _) => format!(
            "this machine is {}, as you set it ({found}); --clear goes back to what the agent \
             finds out",
            management.as_str()
        ),
        (None, Ok(management @ (Management::Managed | Management::Personal))) => format!(
            "this machine is {}, as {} says; if that's wrong, set it: proofkin agent device \
             managed|personal --profile {name}",
            management.as_str(),
            probe.as_deref().unwrap_or("the machine")
        ),
        (None, _) => format!(
            "whether this machine is company-managed is unknown: {found}; set it: proofkin \
             agent device managed|personal --profile {name}"
        ),
    };
    println!("profile '{name}': {said}");
    if changed {
        println!("A running agent tells its bosses when it starts again.");
    }
    Ok(())
}

/// `proofkin agent devbox`: sets the Microsoft Dev Box this machine is to `devbox`, or with
/// `clear` forgets it, then says what its agent tells its bosses.
pub(super) fn run_devbox(devbox: Option<DevBox>, clear: bool, profile: &ProfileArg) -> Result<()> {
    let profile = Profile::open(&profile.name)?;
    let changed = devbox.is_some() || clear;
    if changed {
        profile.set_devbox(devbox)?;
    }
    let name = &profile.name;
    match profile.reload()?.machine_settings()?.devbox {
        Some(devbox) => println!(
            "profile '{name}': this machine is Dev Box {devbox}, as its agent tells its own bosses"
        ),
        None => println!(
            "profile '{name}': no Dev Box is set; set the one this machine is: proofkin agent \
             devbox --dev-center NAME --project NAME --name NAME --profile {name}"
        ),
    }
    if changed {
        println!("A running agent tells its bosses when it starts again.");
    }
    Ok(())
}

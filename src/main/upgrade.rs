use super::*;

pub(super) fn release_api_base() -> Result<reqwest::Url> {
    let api_base = reqwest::Url::parse("https://api.github.com/")?;
    Ok(api_base)
}

pub(super) async fn run_upgrade(version: Option<Version>, allow_unattested: bool) -> Result<()> {
    if let Some(refusal) = proofkin::upgrade::image_refusal() {
        bail!("{refusal}");
    }
    let Some(repo) = option_env!("PROOFKIN_RELEASE_REPO") else {
        bail!(
            "this proofkin was built from source, so --upgrade doesn't replace it: update it the way you built it, or install a release with the installer (README, Install)"
        );
    };
    let api_base = release_api_base()?;
    let profiles_root = proofkin::profile::profiles_root().ok();
    let (token, token_env) = release_token_from_env();
    let source = proofkin::upgrade::ReleaseSource::configured(None)?;
    let trust = proofkin::upgrade::attestation::TrustRoot::sigstore();
    let upgrade = Upgrade {
        repo,
        target: env!("PROOFKIN_TARGET"),
        current_version: env!("CARGO_PKG_VERSION"),
        exe: &std::env::current_exe().context("could not find the running executable")?,
        api_base: &api_base,
        token: token.as_deref(),
        token_env,
        github_cli: &GhOnPath,
        profiles_root: profiles_root.as_deref(),
        source: source.as_ref(),
        trust: &trust,
        allow_unattested,
    };
    println!("{}", upgrade.run(version, try_binary).await?);
    Ok(())
}

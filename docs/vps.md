# Host Proofkin on a VPS

This guide runs a Proofkin boss on a server under your own domain, such as
`proofkin.example.com` on a Hostinger VPS with Ubuntu. It uses the container image each
release publishes and [deploy/compose.yaml](../deploy/compose.yaml):

- **proofkin**, the agent, with its web UI (`--ui`) on an internal network only, and its
  profile on a volume;
- **caddy**, a reverse proxy that gets and renews the TLS certificate for your domain by
  itself and forwards the headers the web UI checks.

Only two ports are open to the internet: 443 (Caddy) and the agent's UDP peer port. Each
browser tab signs in with GitHub, as an account you allow.

What the hosted boss does: it plans, chats, keeps your plans and runs, and delegates work
to its peers, which run the tasks on their own computers. The image holds only the
`proofkin` binary: no Node.js, Copilot CLI, git or GitHub CLI, so it starts without
`--providers` and runs no models itself.

## 1. The server

Any Linux VPS with Docker works; 1 vCPU and 1 GB of memory are enough. On Hostinger, pick
**Ubuntu 24.04** (or the *Ubuntu 24.04 with Docker* template, which skips the install
below). Sign in over SSH and install Docker Engine with its compose plugin:

```sh
curl -fsSL https://get.docker.com | sudo sh
docker compose version
```

Get the deploy files of the release you run (here the newest; use a tag such as `v0.53.0`
to pin one):

```sh
git clone --depth 1 https://github.com/mcbelton/proofkin.git
cd proofkin/deploy
```

## 2. DNS

At your domain's DNS (on Hostinger: **hPanel** › **Domains** › your domain › **DNS / Nameservers**),
add an `A` record for the name the web UI answers at, pointing at the VPS's IPv4 address,
and an `AAAA` record for its IPv6 address if it has one:

| Type | Name | Points to |
|---|---|---|
| `A` | `proofkin` (or `@` for the domain itself) | the VPS's IPv4 address |
| `AAAA` | `proofkin` | the VPS's IPv6 address |

Check it resolves before you start Caddy, which asks Let's Encrypt for a certificate as
soon as it starts: `dig +short proofkin.example.com` prints the VPS's address.

## 3. The firewall

Open SSH, 443 (TCP for HTTPS, UDP for HTTP/3) and the peer port (UDP, 7777 by default), and
nothing else:

```sh
sudo ufw allow OpenSSH
sudo ufw allow 443/tcp
sudo ufw allow 443/udp
sudo ufw allow 7777/udp
sudo ufw enable
```

Hostinger's VPS firewall (**hPanel** › **VPS** › **Security** › **Firewall**) applies in
front of the server: give it the same rules, or leave it off.

Docker publishes container ports past `ufw`'s rules, so what the compose file publishes is
what's open: only `443` and the peer port. Never add `ports:` for the web UI's 7420. Caddy
proves it holds the domain over 443 itself (TLS-ALPN), so port 80 stays closed; browsers
need `https://` in the address.

## 4. The identity key

A container has no key store, so the agent's identity key, who it is to its peers, comes
from a file you make once and mount read-only. It must hold 64 hex digits and belong to
the image's user (65532), readable by it alone:

```sh
umask 077
openssl rand -hex 32 > proofkin_identity
sudo chown 65532:65532 proofkin_identity
sudo chmod 600 proofkin_identity
```

Keep a copy somewhere safe, outside the server: a new key is a new agent, which your peers
would have to allow again. The agent never stores the key in its profile, the image or its
log. It refuses a file its group or other users may read ("is readable by others":
`chmod 600` it), and a missing or unreadable file stops it rather than make a new identity
("Permission denied": the file must belong to 65532).

Moving a boss that keeps its secrets in files (`PROOFKIN_SECRET_STORE=file`)? Its key is
`profiles/<name>/secrets/identity` in the same format: use that file instead. A key in the
Windows Credential Manager or a keyring can't be copied out; start with a new one.

## 5. Start it

```sh
cp .env.example .env
nano .env               # PROOFKIN_DOMAIN=proofkin.example.com; PROOFKIN_VERSION=<a release, such as 0.53.0>
docker compose up -d
docker compose ps       # proofkin: healthy; caddy: running
docker compose logs -f  # Ctrl+C stops following, not the agent
```

The agent's log shows its endpoint id and ticket, and the web UI's address inside the
container, never the link with its token.

## 6. Allow your domain and the GitHub sign-in

The web UI answers only at the hosts the profile allows (#942), and a tab there signs in
with GitHub (#944). Run the CLI in the running container; the agent picks up each change
within seconds:

1. Register a GitHub OAuth app once, as in
   [Reach the web UI through a Dev Tunnel](web-ui.md#reach-the-web-ui-through-a-dev-tunnel):
   any name, homepage and callback URL, **Enable Device Flow** checked, no client secret.
2. Allow the domain, the app and your GitHub account (the hosted boss has no GitHub
   account of its own, so add every account that may sign in):

```sh
docker compose exec proofkin proofkin ui hosts add proofkin.example.com --profile boss
docker compose exec proofkin proofkin ui github-app Ov23liAbCdEf12345678 --profile boss
docker compose exec proofkin proofkin ui github-users add <your-github-login> --profile boss
```

3. Open `https://proofkin.example.com/`, enter the code the page shows at
   `github.com/login/device`, and the tab opens.

Caddy keeps the `Host` header and sets `X-Forwarded-For`, `X-Forwarded-Proto` and
`X-Forwarded-Host` (replacing any a browser sent), as the web UI's proxy checks expect
(#993): a forwarded request is never this computer's, and its `Host` must be the host it
was forwarded for. Don't add `header_up Host` to the Caddyfile. The web UI listens on
`0.0.0.0` inside the container (`--ui-listen`) and counts only requests from the
container itself as local, so nothing reaches its API without the sign-in, even on the
container network. MCP, A2A and the agent card never answer there.

Keep the GitHub sign-in: `--no-github-sign-in` would let the link alone open the page from
anywhere on the internet. `docker compose exec proofkin proofkin open --sign-out --profile boss`
signs out every tab.

## 7. Reach your peers

The agent reaches relays and peers over the internet from the container (the `outbound`
network), as on a laptop: outbound HTTPS to the relays always works, and the published UDP
peer port lets peers connect directly. Share its ticket and allow theirs:

```sh
docker compose exec proofkin proofkin peers id --profile boss
docker compose exec proofkin proofkin peers allow <their-ticket> --profile boss
```

On each peer, allow the boss's ticket (`proofkin peers allow <ticket> --profile <name>`), or
send an invite (`proofkin invite`). The ticket stays the same across
restarts and upgrades: it comes from the identity key. To use another peer port, set
`PROOFKIN_PEER_PORT` in `.env` and open that UDP port instead of 7777.

## 8. Back up

Everything the boss keeps (settings, allowlist, plans, runs, sessions and its other
secrets, as owner-only files) is on the `proofkin-data` volume, which compose names
`proofkin_proofkin-data`. The identity key is your separate copy from step 4. Stop the
agent for a consistent copy:

```sh
docker compose stop proofkin
docker run --rm -v proofkin_proofkin-data:/data:ro -v "$PWD":/backup busybox \
  tar czf /backup/proofkin-data-$(date +%F).tar.gz -C /data .
docker compose start proofkin
```

Keep the archive private: it holds the profile's secrets. To restore, into an empty volume:

```sh
docker compose down
docker volume rm proofkin_proofkin-data
docker volume create proofkin_proofkin-data
docker run --rm -v proofkin_proofkin-data:/data -v "$PWD":/backup busybox \
  tar xzf /backup/proofkin-data-2026-12-04.tar.gz --numeric-owner -C /data
docker compose up -d
```

Hostinger's VPS snapshots copy the whole server too, but restore it all at once.

## 9. Upgrade

Each release publishes `ghcr.io/mcbelton/proofkin:<version>` (and `latest`) for amd64 and
arm64. Upgrade by pulling the next tag:

```sh
nano .env               # PROOFKIN_VERSION=0.54.0
docker compose pull
docker compose up -d
```

To go back, set the earlier version and run the same two commands. `proofkin --upgrade`
inside the image says to pull the next tag instead of replacing the binary; it stays for
installs from `install.ps1` and `install.sh`. Read the release notes for changes to
`deploy/`, and `git pull` the deploy files to match.

## Security

- **What's open**: 443 to Caddy, which forwards to the web UI, and the UDP peer port, which
  speaks only Proofkin's encrypted peer protocol to allowlisted peers. The web UI's port is
  on the internal network `ui`, which only Caddy shares and which has no way out.
- **Who gets in**: a tab at your domain needs a GitHub sign-in by an account you allowed;
  the API refuses every request without a token or session (`401`), and requests at any
  other host (`403`).
- **The image** runs as user 65532, not root, without a shell or package manager
  (distroless), with a read-only root file system, no capabilities and
  `no-new-privileges`. `docker stop` stops the agent like Ctrl+C.
- **Secrets** stay out of the image and the compose file: the identity key in its mounted
  file, the others in the profile volume as files only their owner may read
  (`PROOFKIN_SECRET_STORE=file`), and `.env` holds none.
- **One agent per container**: every profile but a digital worker's uses the mounted key, so
  run one boss per container.

## When something's wrong

- **No certificate** (the browser can't connect, `docker compose logs caddy` shows ACME
  errors): check DNS points at the VPS and 443 is open in both firewalls.
- **`forbidden host`**: the domain isn't allowed yet: step 6.
- **The page asks for a GitHub client ID**: run `ui github-app` from step 6.
- **Your account is refused**: add it with `ui github-users add`.
- **The agent restarts or stays unhealthy**: `docker compose logs proofkin` says why, such
  as the identity file's permissions (step 4). `docker compose exec proofkin proofkin ui
  health --port 7420` runs the health check by hand.
- More in [troubleshooting](troubleshooting.md#reaching-the-web-ui-remotely).

## What the tests check

CI builds the image on main and on every pull request that changes what it is built from
(the Dockerfile, deploy/, scripts/image-smoke.sh, Cargo.toml or Cargo.lock) by more than
[a version bump](troubleshooting.md#how-long-ci-takes), and runs
[scripts/image-smoke.sh](../scripts/image-smoke.sh) on it: the container starts and its
health check passes, `/api/state` refuses requests without a token (through a proxy at an
allowed host, and straight to the container), the image runs as 65532 without a shell, the
identity comes from the mounted file and a file readable by others is refused, and neither
the key nor the link reaches the log or the volume. A release runs it on each architecture
before pushing the image. The claim `VPS-1057` in
[evidence/claims/1057-vps-container.json](../evidence/claims/1057-vps-container.json) names
the tests:

- `secret_files::a_mounted_identity_file_is_the_agents_identity_and_nothing_is_stored`
- `secret_files::an_identity_file_readable_by_others_is_refused_without_showing_the_key`
- `secret_files::an_identity_file_that_is_not_a_key_is_refused_without_showing_its_text`
- `lib::ui::a_web_ui_listening_beyond_loopback_takes_only_loopback_peers_as_this_computer`
- `ui::a_web_ui_listening_beyond_loopback_passes_its_health_check_and_refuses_the_api_without_a_token`
- `upgrade::cli_upgrade_in_the_container_image_says_to_pull_the_next_tag`
- `container::the_image_builds_the_locked_release_and_runs_it_as_a_non_root_user_without_a_shell`
- `container::the_compose_file_publishes_only_tls_and_the_peer_port_and_mounts_the_identity_read_only`
- `container::ci_smoke_tests_the_image_and_a_release_pushes_it_tagged_with_its_version`
- `container::ui_health_fails_when_no_web_ui_answers_on_the_port`

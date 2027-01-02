# Settings: where a value comes from, its history and remote access

Issue [#2622](https://github.com/mcbelton/proofkin/issues/2622), a follow-up of
[#2565](https://github.com/mcbelton/proofkin/issues/2565). One change in **Settings** can
alter what acts in your name, so Settings says where each value comes from, keeps a history of
who changed it and lets you take a change back. This page describes three parts:

- [Inherited, Modified and Reset](#inherited-modified-and-reset)
- [Merges and sign-offs kept with the owner](#merges-and-sign-offs-kept-with-the-owner)
- [The change history](#the-change-history)
- [Remote access devices](#remote-access-devices)
- [Bringing the tools a model's shell needs (`bring_tools`)](#bringing-the-tools-a-models-shell-needs-bring_tools)

They follow guidelines 5.3, 5.7 and 5.8 of the
[Settings guidelines](ux-guidelines.md#settings).

A link can open one setting: `#settings/<section>/<setting>`, such as
`#settings/agent/auto-resume` or `#settings/agent/delegate`. It opens the section, scrolls to
that setting's card, moves focus to its heading and marks the card briefly. An unknown
setting opens the section's top, as `#settings/<section>` does. Leaving Settings returns the
focus to the main page's link that opened it, or to the gear.

## Inherited, Modified and Reset

Wherever a value can be overridden (a repository's Inbox policies, a peer's allowlist, a
folder's checks), the setting says in words where its value comes from:

| It says | When |
|---|---|
| **Default: ask** | Nothing was set: the built-in default applies. |
| **Inherited from Where CI's checks run** | The value comes from a wider setting, here the profile's **Where CI's checks run** for a folder without its own, and nothing was set for this one. |
| **Set for this repository** | You set it for this repository, peer, folder, handler or agent. It is **Modified** when it differs from what it would otherwise get; a value set to that same value is not. |

- **Each setting has its own Reset.** **Reset** removes only that override and the setting
  goes back to what it inherits or to its default. It doesn't touch any other setting. A Reset
  that lowers what is allowed applies at once; one that raises it, such as a repository's
  `practice` back to the handler's `ask`, asks first and names the effect.
- **Settings search has a Modified filter.** **Modified only**, under the search, lists only the
  settings with a modified value, across every section, so you can see everything you changed
  in one place. It combines with the search words.

Which value wins when two settings disagree is stated by each setting, as before: the most
specific scope for a preference, the most restrictive for a safety limit
([the Settings guidelines](ux-guidelines.md#settings)).

**Settings › Merging › Ask code owners for approval**
([#4783](https://github.com/mcbelton/proofkin/issues/4783)) follows these rules for
each repository, by host, owner and name: *Ask for approval* (on, off; default **Default:
off**), its Teams channel (default none), *Mail the people who can approve* (on, off; default off, also when
the channel is on), *Mention the whole channel* (on, off; default off), *Reminder* (off, or
after 1 to 40 working hours; default off) and the *Working hours* it counts (days, from and to,
time zone; default Monday to Friday, 9 to 17 in the boss's time zone). *On* needs a channel or
mail. Each says where its value comes from, has its own **Reset** and is kept in the change
history (`#settings/merging/approval-messages`). Turning it on, turning mail on, changing the
channel while it is on, or mentioning the whole channel, asks first; turning any of them off, a
Reset, and the reminder's values apply at once. The people that mail and mentions need (login,
name and a confirmed address) are kept once for the profile, not for a repository: **Confirm
people…** in a repository's dialog confirms them, and removing one deletes their address, also
from the change history. The settings can also be read and
changed with `proofkin repo notify`
([details](pull-request-steps.md#asking-code-owners-for-approval-4783),
[trust](trust.md#asking-code-owners-in-a-teams-channel)).

## Merges and sign-offs kept with the owner

([#4620](https://github.com/mcbelton/proofkin/issues/4620).) Besides the boss's own switches
(`proofkin plans merge` and `proofkin plans delegate`), a project and a repository can keep
merges and sign-offs with you. Unlike the settings above, none of them is inherited as a
value: the **stricter** one wins, whoever starts the plan
([who merges and signs off](pull-request-steps.md#who-merges-and-signs-off)).

| Where | How | Options |
|---|---|---|
| A project | `proofkin project create … --merge … --delegate …` | `--merge owner`, `--delegate off` |
| A repository, connected or not | `proofkin inbox repo set <repo> --merge … --delegate …` | the same |

- `--merge owner` keeps its pull requests' merges with you, and `--delegate off` its plans'
  sign-offs. **`default` goes back to the boss's setting**, which is what a project or a
  repository without the setting has. An option you leave out stays as it is.
- `proofkin project list`, `proofkin inbox repo list`, `proofkin repo list` and
  `proofkin repo show` say what each keeps.
- **The project's form** in Settings › GitHub and the tracker shows and changes a project's
  setting too, under **What stays with you**. A repository's is set with the command.
- A project's setting is for its own plans. A repository's is for everything the boss does
  there, and goes by the repository's name: set it again after a rename or a transfer.
- These settings have no history or Reset yet: change them with the commands above or in the
  form.

More: [keep merges and sign-offs with the owner](plans.md#keep-merges-and-sign-offs-with-the-owner),
[commands](commands.md).

## The change history

Handler policies, stand-in settings and instructions (with each place's brief), each repository's
messages to code owners, and allowlists keep a history of their changes. Each entry reads like
*Changed by you yesterday, 09:00 · web UI*: who changed it (you, a peer by its name, or
Proofkin), when, and where from (web UI, CLI, peer or automatic).

**History…** shows changes in words, not raw JSON
([#3790](https://github.com/mcbelton/proofkin/issues/3790)).

- For [Inbox handlers](inbox.md#data-handling-and-retention), each line names the action
  and, where it applies, the repository. If you remove a repository's own policy, the line
  shows the policy it inherits, even if it stays the same: *File an issue or work item in
  owner/repo: from auto to the action's setting (auto)*. A separate line says when `auto`
  acts if that changed.
- Other settings show the path to each changed field (*Brief › Sources: from 3 to 5*) or
  what a list gained and lost (*Labels: added Finance; removed General*). Values include
  *Not set*, *Empty*, *On* and *Off*. A complex list item gets a short summary.
- For entries longer than five lines, **Show all N changes** reveals the rest.
  **Show fewer changes** returns to the first five.
- **It keeps the last 20 changes per setting, with no time limit.** An older entry is dropped
  when a twenty-first change is made, and no entry is dropped because it is old.
- **Each entry keeps the value before the change**, so the history can show what it was.
- **Restore previous value** is offered only while that value still applies: on the setting's
  last change, while the setting still has the value that change set. Once the setting has
  changed again, an older entry has no Restore and says why. A restore made anyway, from an
  older page, is refused and changes nothing. A restore is a change of its own, so it can be
  restored in turn.
- **Some restores are never offered, and the entry says why:** the change that added or removed
  an Inbox handler (remove or add it instead), a place's brief once the stand-in no longer
  listens there, and a peer's earlier name once another peer on the allowlist has it.
- **A restore that gives more, or removes a peer, asks first:** earlier handler policies that
  let it do more (say `auto` where it now practices), another person's peer getting full access
  again, messages to code owners that would reach more again, and restoring a peer's addition,
  which removes it from the allowlist.

What the history records and shows is listed in
[Trust, privacy and compliance](trust.md#settings-history-and-remote-access).

## Remote access devices

**Settings** › **Remote access** › **Signed-in devices** lists each device signed in to this
agent's web UI, on this computer or from another place (see
[Reach the web UI through a Dev Tunnel](web-ui.md#reach-the-web-ui-through-a-dev-tunnel)).
Each browser tab signs in on its own, so a browser with two tabs open shows two rows. Each row
shows:

- the device's name, in Proofkin's own words from its browser, such as *Edge on Windows*;
- when it was first seen and when it was last seen;
- how it signed in: with the agent's link, or with GitHub as an account at an allowed host;
- **This device**, on the row of the tab you are using now.

Two buttons end a session, each asking first as it can't be undone:

- **Revoke**, on every other row, ends that device's session on the server at once: its next
  request is refused, and its open page stops updating, as its live connection closes. It has
  to sign in again to come back. The list then shows what the agent says is left.
- **Revoke all others** revokes every device but this one, including this browser's other tabs.
  This device stays signed in, so you don't lock yourself out. A tab opened with the agent's
  link isn't one of the devices: it says so, and it stays signed in whatever you revoke.

Revoke ends a session only; it doesn't remove the tunnel's host or the allowed GitHub
accounts, which stay as they are
([troubleshooting](troubleshooting.md#reaching-the-web-ui-remotely)).

## Bringing the tools a model's shell needs (`bring_tools`)

([#4895](https://github.com/mcbelton/proofkin/issues/4895).) On Windows, a serving agent brings
PowerShell 7, Python and Node.js when it starts, the first two when the machine has none that will
do, Node.js when it has none at all ([when and where](install.md#the-tools-a-models-shell-needs-on-windows),
[what it does without](lifecycle.md#a-windows-worker-and-its-shell)). The setting is **Settings ›
This agent › Tools for models' shell**, saved as `bring_tools` in the profile:

| Setting | Default | What it does |
|---|---|---|
| `bring_tools` | **on** | Lets the agent download the tools the machine lacks, from its next start on. **Off**: it downloads nothing, nor tries a failed download again, and the tools must already be on the machine. A digital worker downloads nothing either when its owner's profile has it off. |

`proofkin setup` is for the machine, not a profile: it doesn't read this setting, and
`proofkin setup --no-tools` is what keeps it from downloading.

- With it off, a Windows worker that has no PowerShell 7 the sandbox can start takes no Copilot
  step with a shell. Its row says why, and the boss places such steps on another member.
  Read-only work, and Claude's and Codex's, goes on.
- A copy that is there already, the machine's or Proofkin's, is used whatever the setting says.
- Turning it off removes nothing already brought. An older version goes once nothing uses it.
- It changes nothing on Linux and macOS.
- `proofkin doctor` shows what each tool is, and from where, whatever the setting
  ([the lines](commands.md#doctor-and-the-tools-a-models-shell-needs)).

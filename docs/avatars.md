# Avatars: what each agent is, and which machine it runs on

Every agent, digital worker, squad and custom (factory) agent in the web UI has a picture of its
own, drawn in the page from its key (#717): a mirrored 5×5 pattern on a two-color gradient. An
agent's key is its endpoint id, so its avatar is the same in every agent's web UI and a peer
can't take another's by copying its name. On top of that picture, each avatar says what it is,
and each agent's name has the mark of the machine it runs on beside it (#1816), so a boss's
lists show at a glance which agent is the boss, which peers are someone else's, and which agents
share a machine (and with it a CPU, memory and disk budget).

- [What each avatar is](#what-each-avatar-is)
- [How the page knows](#how-the-page-knows)
- [Machine marks](#machine-marks)
- [Themes, forced colors, small avatars and the tab's icon](#themes-forced-colors-small-avatars-and-the-tabs-icon)
- [Tests](#tests)

## What each avatar is

| Who | Shape | Corner mark | Its words |
| --- | --- | --- | --- |
| The boss | circle | a crown | `boss` |
| Another person's peer | circle | a person | `carol's peer` (the account on the allowlist), or `another person's peer` |
| A digital worker | hexagon | a robot | `digital worker of boss` (its owner) |
| A custom (factory) agent | hexagon | a spark | `custom agent` |
| A squad | rounded square | a group | `squad` |
| One of your own peers | circle | none | none |

The picture is decorative. An avatar with a kind says it in words: the words are its tooltip and
what screen readers read, and the agent's name is always beside it.

## How the page knows

The kind comes only from what this agent knows, never from a name a peer gives itself:

- **The boss.** This agent is one when it isn't a digital worker and has digital workers of its
  own, or a connected peer lets it control or upgrade it. On another agent, the boss is the one
  that agent names its boss: a digital worker's owner's agent (by its key, from the worker's
  profile), or a peer its allowlist lets control it or upgrade it (`proofkin peers control boss
  on`, `proofkin peers upgrades boss on`, or the same switches in its **Change…**).
- **Another person's peer.** One the allowlist marks as another person's, or that isn't your own
  by [the one rule](internet-p2p.md#your-own-peers) (`own_peer` in each `trusted` entry of
  `/api/state`). It is named by the GitHub account it proved to this agent, else by the one typed
  for it; another person's digital worker shows this mark too.
- **A digital worker.** This agent, when its profile says so; a connected peer whose hello names
  its owner; or one of this agent's own digital workers.
- **A custom agent** and **a squad**, from the Agent factory's list and the squads you keep.

## Machine marks

Each agent reports the id of the machine it runs on (`machine.id` of each peer in `/api/state`,
and `machine` of this agent). Agents that report the same id share a mark drawn from it as
avatars are drawn from keys: a small screen after their names. The machine is shown as each agent
reports it: a name puts no agent on a machine. The marks show:

- after this agent's name in the header, its tooltip naming the machine and the agents on it,
  words screen readers read too;
- after each connected peer's name in **Peers**, which groups the peers by machine: a machine's
  heading has its mark too, and says **Same machine as boss (this agent)** when this agent is on
  it.

**Settings › Peers and allowlist** draws no marks: it groups its rows under a heading that names
each machine (**This machine · e55d7401**, **Machine df8c87b9**).

## Themes, forced colors, small avatars and the tab's icon

- The corner badge takes the theme's colors in the light and dark themes, its glyph at least 3:1
  on it; in forced colors it takes the system's colors.
- The 18 px small avatar (a squad's members) leaves the badge out, where it wouldn't be legible;
  its words keep the kind.
- The browser tab's icon is this agent's avatar with its corner mark, so a boss's tab (a crown)
  stands apart from a digital worker's (a hexagon with a robot) and a devbox's (a plain circle).

## Tests

`ui::avatars_are_unique_per_key_and_shaped_by_kind` (`tests/avatars.test.cjs`) checks each kind's
shape, mark and words, in both themes and in forced colors and at the small size; the kinds a
boss, a digital worker and a devbox see, and that no name changes a kind, a picture or a
machine's mark; that the same machine id gives the same mark and others another; and the tab's
icon of a boss, a worker and a devbox. `ui::peers_are_grouped_by_machine_with_its_resources_budget_and_warnings`
checks the mark and the line on a machine's heading in **Peers**.
`ui::the_state_says_this_agents_machine_as_its_peers_on_it_report_theirs` and
`ui::the_allowlist_says_which_peers_are_the_owners_own_by_the_one_rule` check the two facts the
page reads from `/api/state` (claims UI-AVATAR-MARKS-1816 and UI-MACHINE-MARKS-1816).

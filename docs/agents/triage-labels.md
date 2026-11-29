# Triage Labels

The skills speak in terms of five canonical triage roles. This file maps those roles to the actual label strings used in this repo's issue tracker.

| Label in mattpocock/skills | Label in our tracker | Meaning                                  |
| -------------------------- | -------------------- | ---------------------------------------- |
| `needs-triage`             | `needs-triage`       | Maintainer needs to evaluate this issue  |
| `needs-info`               | `needs-info`         | Waiting on reporter for more information |
| `ready-for-agent`          | `ready-for-agent`    | Fully specified, ready for an AFK agent  |
| `ready-for-human`          | `ready-for-human`    | Requires human implementation            |
| `wontfix`                  | `wontfix`            | Will not be actioned                     |

One more label of this repo, outside the five roles (ruling: Rafael 2026-11-29, set up as in live6ix):

| Label        | Meaning                                     | Who applies it                                                                                       |
| ------------ | ------------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| `Sandcastle` | Ticket queued for the Sandcastle agent loop | Rafael only, on an issue already `ready-for-agent`; a triage agent never applies it (`AGENTS.md`, "Sandcastle loop") |

When a skill mentions a role (e.g. "apply the AFK-ready triage label"), use the corresponding label string from this table.

Edit the "Label in our tracker" column to match whatever vocabulary you actually use.

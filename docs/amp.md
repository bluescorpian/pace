# pace's Amp plugin

`pace setup` writes pace's Amp plugin to `pace/` in Amp's system plugins
directory (`$XDG_CONFIG_HOME/amp/plugins`, else `~/.config/amp/plugins`)
when Amp's config directory, `~/.config/amp`, exists, and replaces it with
each upgrade's version; `pace setup --remove` deletes it. It rewrites the
same lines as the [Claude Code plugin](../claude-code/README.md), by the
same rules, before Amp runs them; Amp asks no approval, so there is none
for it to sit after. `pace setup` also puts the rule in Amp's
`AGENTS.md`, so the agent queues its heavy commands while the plugin is
off or standing down.

## Turning it on

It is off until you turn it on. Amp's permission control is a plugin on
the same tool-call event, often a workspace or personal one kept in Amp's
hosted repositories, which pace's plugin cannot see; Amp does not define
the order in which plugins see a tool call, and a permission plugin must
judge the command as the agent typed it. So first check that no workspace
or personal plugin of yours judges shell commands, then set
`"pace.enabled": true` in Amp's settings and run Reload Configuration in a
running thread.

Other settings: `pace.patterns` and `pace.binary`, as the Claude Code
plugin's `patterns` and `binary` options. `PACE=0` turns it off.

## When it stands down

Even when on, it stands down, registering nothing, while any other plugin
in the system or project plugin directory mentions `tool.call`, loads code
from outside its own directory, or cannot be read. By Amp's precedence
(project, system, personal, workspace), a plugin named `pace` in a
project's `.amp/plugins/` replaces this one there, and this one replaces
any personal or workspace plugin named `pace`. It does nothing on
Windows, where Amp's shell is not documented.

The plugin and its reasons: [amp/index.ts](../amp/index.ts), decision 34
in [the design](design/README.md).

//! Agent settings: the ACP agents Kuery knows, the ones added by hand, and
//! how each starts. Choosing and configuring a provider replaces typing a
//! command.
use std::collections::BTreeMap;

use super::*;
use crate::assets::AppIcon;
use crate::settings::{AgentConfig, CustomAgent};
use gpui_kit::SharedString;

/// An agent the panel can offer, known or added by hand.
#[derive(Clone, Debug)]
pub(super) struct Provider {
    pub name: String,
    /// The command discovery found; `None` for one that is not installed.
    pub found: Option<String>,
    pub config: AgentConfig,
    /// Its place in the list of agents added by hand.
    pub custom: Option<usize>,
}

impl Provider {
    /// The program and arguments, before any environment.
    pub fn command(&self) -> Option<&str> {
        Some(self.config.command.trim())
            .filter(|command| !command.is_empty())
            .or(self.found.as_deref())
    }

    /// What Kuery runs: the environment, then the command.
    pub fn launch(&self) -> Option<String> {
        self.command()
            .map(|command| launch_string(command, &self.config.env))
    }
}

/// `KEY=value … command args`, the form an ACP command accepts.
pub(super) fn launch_string(command: &str, env: &BTreeMap<String, String>) -> String {
    let mut parts: Vec<String> = env
        .iter()
        .map(|(key, value)| format!("{key}={}", quote(value)))
        .collect();
    parts.push(command.to_owned());
    parts.join(" ")
}

fn quote(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+,".contains(c));
    if plain {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

/// Reads `KEY=value` lines; blank lines and `#` comments are skipped.
pub(super) fn parse_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("Write each variable as NAME=value: {line}"))?;
        let key = key.trim();
        let valid = key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(format!("“{key}” is not a variable name."));
        }
        env.insert(key.to_owned(), value.trim().to_owned());
    }
    Ok(env)
}

fn format_env(env: &BTreeMap<String, String>) -> String {
    env.iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Which provider the form below a row changes.
#[derive(Clone, PartialEq)]
pub(super) enum Editing {
    Known(String),
    Custom(usize),
    New,
}

pub(super) struct Editor {
    editing: Editing,
    name: Option<Entity<InputState>>,
    command: Entity<InputState>,
    env: Entity<TextareaState>,
    error: Option<String>,
}

#[derive(Default)]
pub(super) struct SettingsView {
    editor: Option<Editor>,
    /// Shows commands, variables and agents Kuery did not find.
    pub(super) advanced: bool,
}

impl AgentPanel {
    /// Every known agent, installed or not, then the ones added by hand.
    pub(super) fn providers(&self) -> Vec<Provider> {
        let known = agent_discovery::known().map(|name| Provider {
            name: name.to_owned(),
            found: self
                .agents
                .iter()
                .flatten()
                .find(|agent| agent.name == name)
                .map(|agent| agent.command.clone()),
            config: self.provider_config.get(name).cloned().unwrap_or_default(),
            custom: None,
        });
        let custom = self
            .custom_agents
            .iter()
            .enumerate()
            .map(|(i, agent)| Provider {
                name: agent.name.clone(),
                found: None,
                config: AgentConfig {
                    command: agent.command.clone(),
                    env: agent.env.clone(),
                },
                custom: Some(i),
            });
        known.chain(custom).collect()
    }

    /// The providers Kuery can start now.
    pub(super) fn available(&self) -> Vec<Provider> {
        self.providers()
            .into_iter()
            .filter(|provider| provider.launch().is_some())
            .collect()
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_permissions = false;
        self.settings = Some(SettingsView::default());
        // Look again, so an agent installed since the panel opened shows up.
        self.look_again(window, cx);
    }

    pub(super) fn look_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agents.take().is_some() {
            self._discovery = Self::discover_agents(window, cx);
        }
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings = None;
        self.focus(window, cx);
        cx.notify();
    }

    /// Makes a provider the one new chats start with.
    pub(super) fn use_provider(&mut self, launch: String, cx: &mut Context<Self>) {
        if !cfg!(test)
            && launch != settings::agent_command()
            && let Err(error) = settings::set_agent_command(&launch)
        {
            self.error = Some(format!("Could not save the default agent: {error}"));
        }
        self.command = launch;
        self.failed = None;
        cx.notify();
    }

    fn edit(&mut self, editing: Editing, window: &mut Window, cx: &mut Context<Self>) {
        let provider = match &editing {
            Editing::Known(name) => self.providers().into_iter().find(|p| &p.name == name),
            Editing::Custom(i) => self.providers().into_iter().find(|p| p.custom == Some(*i)),
            Editing::New => None,
        };
        let config = provider
            .as_ref()
            .map(|p| p.config.clone())
            .unwrap_or_default();
        let placeholder = match provider.as_ref().and_then(|p| p.found.clone()) {
            Some(found) => found,
            None if editing == Editing::New => "my-agent --acp".to_owned(),
            None => "Full path and arguments".to_owned(),
        };
        let name = (editing == Editing::New)
            .then(|| cx.new(|cx| InputState::new(window, cx).placeholder("Name")));
        let command = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(config.command.clone())
        });
        let env = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 6)
                .placeholder("NAME=value, one per line")
        });
        let text = format_env(&config.env);
        env.update(cx, |env, cx| env.set_value(text, window, cx));
        let first = name.clone();
        if let Some(view) = &mut self.settings {
            view.editor = Some(Editor {
                editing,
                name,
                command: command.clone(),
                env,
                error: None,
            });
        }
        match first {
            Some(name) => name.update(cx, |input, cx| input.focus(window, cx)),
            None => command.update(cx, |input, cx| input.focus(window, cx)),
        }
        cx.notify();
    }

    fn save_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.settings.as_mut().and_then(|view| view.editor.as_mut()) else {
            return;
        };
        let command = editor.command.read(cx).value().trim().to_owned();
        let name = editor
            .name
            .as_ref()
            .map(|name| name.read(cx).value().trim().to_owned());
        let env = match parse_env(&editor.env.read(cx).value()) {
            Ok(env) => env,
            Err(error) => {
                editor.error = Some(error);
                cx.notify();
                return;
            }
        };
        if !command.is_empty()
            && let Err(error) =
                launch_string(&command, &env).parse::<agent_client_protocol::AcpAgent>()
        {
            editor.error = Some(format!("Kuery cannot read this command. {error}"));
            cx.notify();
            return;
        }
        let editing = editor.editing.clone();
        let before = match &editing {
            Editing::Known(n) => self.providers().into_iter().find(|p| &p.name == n),
            Editing::Custom(i) => self.providers().into_iter().find(|p| p.custom == Some(*i)),
            Editing::New => None,
        }
        .and_then(|p| p.launch());
        let mut providers = self.provider_config.clone();
        let mut custom = self.custom_agents.clone();
        let error = match &editing {
            Editing::Known(n) => {
                let config = AgentConfig { command, env };
                if config.is_empty() {
                    providers.remove(n);
                } else {
                    providers.insert(n.clone(), config);
                }
                None
            }
            Editing::Custom(_) | Editing::New => {
                let index = match editing {
                    Editing::Custom(i) => Some(i),
                    _ => None,
                };
                let name = name
                    .unwrap_or_else(|| index.map(|i| custom[i].name.clone()).unwrap_or_default());
                let taken = agent_discovery::known().any(|known| known == name)
                    || custom
                        .iter()
                        .enumerate()
                        .any(|(i, agent)| agent.name == name && Some(i) != index);
                if name.is_empty() {
                    Some("Give the agent a name.")
                } else if taken {
                    Some("Another agent has this name.")
                } else if command.is_empty() {
                    Some("Enter the command that starts the agent.")
                } else {
                    let agent = CustomAgent { name, command, env };
                    match index {
                        Some(i) => custom[i] = agent,
                        None => custom.push(agent),
                    }
                    None
                }
            }
        };
        if let Some(error) = error {
            if let Some(editor) = self.settings.as_mut().and_then(|v| v.editor.as_mut()) {
                editor.error = Some(error.to_owned());
            }
            cx.notify();
            return;
        }
        if let Err(error) = self.store_providers(providers, custom) {
            if let Some(editor) = self.settings.as_mut().and_then(|v| v.editor.as_mut()) {
                editor.error = Some(format!("Could not save agent settings: {error}"));
            }
            cx.notify();
            return;
        }
        // A changed default keeps being the default.
        let after = match &editing {
            Editing::Known(n) => self.providers().into_iter().find(|p| &p.name == n),
            Editing::Custom(i) => self.providers().into_iter().find(|p| p.custom == Some(*i)),
            Editing::New => self.providers().pop(),
        }
        .and_then(|p| p.launch());
        if let Some(after) = after
            && (before.is_some_and(|before| before == self.command) || self.command.is_empty())
        {
            self.use_provider(after, cx);
        }
        if let Some(view) = &mut self.settings {
            view.editor = None;
        }
        cx.notify();
    }

    fn remove_custom(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut custom = self.custom_agents.clone();
        if index >= custom.len() {
            return;
        }
        let removed = custom.remove(index);
        let launch = launch_string(&removed.command, &removed.env);
        if let Err(error) = self.store_providers(self.provider_config.clone(), custom) {
            self.error = Some(format!("Could not save agent settings: {error}"));
        } else if self.command == launch {
            self.command = self
                .available()
                .first()
                .and_then(Provider::launch)
                .unwrap_or_default();
        }
        if let Some(view) = &mut self.settings {
            view.editor = None;
        }
        cx.notify();
    }

    fn store_providers(
        &mut self,
        providers: BTreeMap<String, AgentConfig>,
        custom: Vec<CustomAgent>,
    ) -> std::io::Result<()> {
        // Tests never touch the user's settings file.
        if !cfg!(test) {
            settings::set_agent_providers(&providers, &custom)?;
        }
        self.provider_config = providers;
        self.custom_agents = custom;
        Ok(())
    }

    pub(super) fn settings_view(
        &self,
        view: &SettingsView,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let (ready, missing): (Vec<_>, Vec<_>) = self
            .providers()
            .into_iter()
            .partition(|provider| provider.launch().is_some());
        let searching = self.agents.is_none();
        let none = ready.is_empty();
        let rows = |list: Vec<Provider>| {
            list.into_iter()
                .map(|provider| self.provider_row(provider, view, cx))
                .collect::<Vec<_>>()
        };
        let adding = view
            .editor
            .as_ref()
            .filter(|editor| editor.editing == Editing::New);
        v_flex()
            .id("agent-settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_4()
            .child(
                v_flex()
                    .gap_2()
                    .child(section_title(
                        "On this computer",
                        Some(
                            Button::new("look-again")
                                .ghost()
                                .small()
                                .icon(Icon::new(IconName::RefreshCw).size(px(13.)))
                                .label(if searching { "Looking…" } else { "Look again" })
                                .disabled(searching)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.look_again(window, cx)),
                                ),
                        ),
                    ))
                    .when(none && !searching, |col| {
                        col.child(note(
                            "No agents found. Kuery uses the ones already on this computer, such as Claude Code, Codex or OpenCode.",
                        ))
                    })
                    .when(!none, |col| {
                        col.child(card().children(rows(ready)))
                            .child(note("Each agent uses its own sign-in."))
                    }),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex().child(
                            Button::new("agent-advanced")
                                .ghost()
                                .small()
                                .icon(
                                    Icon::new(if view.advanced {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(px(12.)),
                                )
                                .label("Advanced")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(view) = &mut this.settings {
                                        view.advanced = !view.advanced;
                                        view.editor = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                    )
                    .when(view.advanced, |col| {
                        col.child(note(
                            "Use the gear on an agent to change its command or variables.",
                        ))
                        .child(section_title(
                            "Another agent",
                            Some(
                                Button::new("add-agent")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::Plus).size(px(13.)))
                                    .label("Add agent")
                                    .disabled(adding.is_some())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.edit(Editing::New, window, cx)
                                    })),
                            ),
                        ))
                        .map(|col| match adding {
                            Some(editor) => {
                                col.child(card().pt_3().child(self.editor_form(editor, cx)))
                            }
                            None => col.child(note(
                                "Add a compatible agent using its launch command.",
                            )),
                        })
                        .when(!missing.is_empty() && !searching, |col| {
                            col.child(section_title("Not found", None))
                                .child(card().children(rows(missing)))
                        })
                    }),
            )
            .child(note(
                "Only use agents you trust. They get the project path, run with your permissions and may send what you share to their provider. Variables are kept in Kuery’s settings file.",
            ))
    }

    fn provider_row(
        &self,
        provider: Provider,
        view: &SettingsView,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let editing = match provider.custom {
            Some(i) => Editing::Custom(i),
            None => Editing::Known(provider.name.clone()),
        };
        let editor = view.editor.as_ref().filter(|e| e.editing == editing);
        let launch = provider.launch();
        let default = launch.as_ref().is_some_and(|l| *l == self.command);
        let id = SharedString::from(provider.name.clone());
        let (dot, status) = match (&launch, provider.custom) {
            (Some(_), _) if default => (theme::GREEN, "Selected".to_owned()),
            (Some(_), Some(_)) => (theme::GREEN, "Added by you".to_owned()),
            (Some(_), None) if !provider.config.command.is_empty() => {
                (theme::GREEN, "Your command".to_owned())
            }
            (Some(_), None) => (theme::GREEN, "Installed".to_owned()),
            (None, _) if self.agents.is_none() => (theme::TEXT_TERTIARY, "Looking…".to_owned()),
            (None, _) => (theme::TEXT_TERTIARY, "Not found".to_owned()),
        };
        let detail = provider
            .command()
            .filter(|_| view.advanced)
            .map(str::to_owned);
        let env_count = provider.config.env.len();
        let actions =
            h_flex()
                .gap_1()
                .flex_shrink_0()
                .when_some(launch.clone().filter(|_| !default), |row, launch| {
                    row.child(
                        Button::new(SharedString::from(format!("use-agent-{id}")))
                            .small()
                            .label("Use")
                            .tooltip("Start new chats with this agent")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.use_provider(launch.clone(), cx)
                            })),
                    )
                })
                .when(view.advanced, |row| {
                    row.child(
                        Button::new(SharedString::from(format!("configure-agent-{id}")))
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::Settings2).size(px(13.)))
                            .accessibility_label(format!("Configure {}", provider.name))
                            .tooltip("Configure")
                            .disabled(editor.is_some())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit(editing.clone(), window, cx)
                            })),
                    )
                });
        v_flex()
            .child(
                h_flex()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .child(monogram(&provider.name, launch.is_some()))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(color(if launch.is_some() {
                                                theme::TEXT
                                            } else {
                                                theme::TEXT_SECONDARY
                                            }))
                                            .truncate()
                                            .child(provider.name.clone()),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .flex_shrink_0()
                                            .text_size(px(11.))
                                            .text_color(color(theme::TEXT_TERTIARY))
                                            .child(div().size(px(6.)).rounded_full().bg(color(dot)))
                                            .child(status),
                                    ),
                            )
                            .when_some(detail.filter(|_| launch.is_some()), |col, detail| {
                                col.child(
                                    div()
                                        .text_size(px(11.))
                                        .font_family(crate::assets::MONO_FAMILY)
                                        .text_color(color(theme::TEXT_TERTIARY))
                                        .truncate()
                                        .child(if env_count > 0 {
                                            format!("{detail} · {env_count} env")
                                        } else {
                                            detail
                                        }),
                                )
                            }),
                    )
                    .child(actions),
            )
            .when_some(editor, |col, editor| {
                col.child(self.editor_form(editor, cx))
            })
    }

    fn editor_form(&self, editor: &Editor, cx: &Context<Self>) -> impl IntoElement {
        let custom = matches!(editor.editing, Editing::Custom(_));
        let reset = matches!(&editor.editing, Editing::Known(name) if self.provider_config.contains_key(name));
        let index = match editor.editing {
            Editing::Custom(i) => Some(i),
            _ => None,
        };
        let help = match &editor.editing {
            Editing::Known(_) => "Leave empty to use what Kuery found.",
            _ => "The program and its arguments. Quote paths that contain spaces.",
        };
        v_flex()
            .gap_2()
            .mx_3()
            .mb_3()
            .p_3()
            .rounded(px(8.))
            .bg(color(theme::GROUND))
            .border_1()
            .border_color(color(theme::HAIRLINE))
            .when_some(editor.name.as_ref(), |col, name| {
                col.child(field_label("Name"))
                    .child(Input::new(name).small().aria_label("Agent name"))
            })
            .child(field_label("Command"))
            .child(
                Input::new(&editor.command)
                    .small()
                    .aria_label("Agent command"),
            )
            .child(note(help))
            .child(field_label("Environment variables"))
            .child(Textarea::new(&editor.env).aria_label("Environment variables"))
            .child(note(
                "Passed only to this agent, for example an API key or a config path.",
            ))
            .when_some(editor.error.clone(), |col, error| {
                col.child(div().text_color(color(theme::AMBER)).child(error))
            })
            .child(
                h_flex()
                    .gap_2()
                    .when(reset, |row| {
                        row.child(
                            Button::new("reset-agent")
                                .ghost()
                                .small()
                                .label("Reset")
                                .tooltip("Use what Kuery found")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(editor) =
                                        this.settings.as_mut().and_then(|v| v.editor.as_mut())
                                    {
                                        editor.command.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                        editor.env.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                    }
                                    this.save_editor(cx);
                                })),
                        )
                    })
                    .when_some(index.filter(|_| custom), |row, index| {
                        row.child(
                            Button::new("remove-agent")
                                .ghost()
                                .small()
                                .icon(Icon::new(AppIcon::Trash).size(px(13.)))
                                .label("Remove")
                                .on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.remove_custom(index, cx)
                                    }),
                                ),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel-agent")
                            .ghost()
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(view) = &mut this.settings {
                                    view.editor = None;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("save-agent")
                            .primary()
                            .small()
                            .label("Save")
                            .on_click(cx.listener(|this, _, _, cx| this.save_editor(cx))),
                    ),
            )
    }

    pub(super) fn settings_header(&self, cx: &Context<Self>) -> impl IntoElement {
        h_flex()
            .flex_1()
            .gap_1()
            .child(
                Button::new("close-agent-settings")
                    .ghost()
                    .small()
                    .icon(Icon::new(IconName::ArrowLeft).size(px(14.)))
                    .accessibility_label("Back to chat")
                    .tooltip("Back to chat")
                    .on_click(cx.listener(|this, _, window, cx| this.close_settings(window, cx))),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Agent settings"),
            )
    }
}

fn card() -> gpui_kit::Div {
    v_flex()
        .rounded(px(8.))
        .border_1()
        .border_color(color(theme::HAIRLINE))
        .bg(color(theme::GROUND))
        .overflow_hidden()
}

fn section_title(title: &'static str, action: Option<Button>) -> impl IntoElement {
    h_flex()
        .justify_between()
        .child(
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(color(theme::TEXT_SECONDARY))
                .child(title.to_uppercase()),
        )
        .children(action)
}

fn note(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .text_color(color(theme::TEXT_TERTIARY))
        .child(text)
}

fn field_label(text: &'static str) -> impl IntoElement {
    div()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color(theme::TEXT_SECONDARY))
        .child(text)
}

/// The provider's initial on a tile; Kuery ships no third-party logos.
fn monogram(name: &str, available: bool) -> impl IntoElement {
    let initial = name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    div()
        .size(px(28.))
        .flex_shrink_0()
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .bg(color(if available {
            theme::ACTIVE_STRONG
        } else {
            theme::ACTIVE
        }))
        .text_color(color(if available {
            theme::TEXT
        } else {
            theme::TEXT_TERTIARY
        }))
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(13.))
        .child(initial)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launch_string_puts_quoted_variables_first() {
        let env = [
            ("API_KEY".to_owned(), "s3cr3t".to_owned()),
            (
                "CONFIG".to_owned(),
                "/Users/me/My Files/agent.toml".to_owned(),
            ),
        ]
        .into();
        let launch = launch_string("my-agent --acp", &env);
        assert_eq!(
            launch,
            "API_KEY=s3cr3t CONFIG='/Users/me/My Files/agent.toml' my-agent --acp"
        );
        assert!(launch.parse::<agent_client_protocol::AcpAgent>().is_ok());
        assert_eq!(
            launch_string("opencode acp", &BTreeMap::new()),
            "opencode acp"
        );
    }

    #[test]
    fn environment_lines_need_a_name_and_an_equals_sign() {
        let env = parse_env("# comment\nA_KEY = one=two\n\n_B=\n").unwrap();
        assert_eq!(env["A_KEY"], "one=two");
        assert_eq!(env["_B"], "");
        assert!(parse_env("not a pair").is_err());
        assert!(parse_env("1BAD=x").is_err());
        assert_eq!(format_env(&env), "A_KEY=one=two\n_B=");
    }

    #[test]
    fn a_command_of_your_own_replaces_the_one_found() {
        let provider = Provider {
            name: "Codex".into(),
            found: Some("codex-acp".into()),
            config: AgentConfig::default(),
            custom: None,
        };
        assert_eq!(provider.launch().as_deref(), Some("codex-acp"));
        let configured = Provider {
            config: AgentConfig {
                command: "/opt/codex-acp".into(),
                env: [("OPENAI_API_KEY".to_owned(), "k".to_owned())].into(),
            },
            ..provider.clone()
        };
        assert_eq!(
            configured.launch().as_deref(),
            Some("OPENAI_API_KEY=k /opt/codex-acp")
        );
        let missing = Provider {
            found: None,
            ..provider
        };
        assert_eq!(missing.launch(), None);
    }
}

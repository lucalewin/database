use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Render, Role,
    StatefulInteractiveElement as _, Styled as _, Subscription, WeakEntity, Window,
    assets::IconName,
    base::StyledExt as _,
    component::{
        ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        dock::{BasePanel, DockArea, Panel, PanelEvent, PanelId, TabGroup},
        form::{Field, Form},
        input::{Input, InputContentType, InputState},
        radio::RadioGroup,
    },
    div,
    prelude::FluentBuilder as _,
    px,
};

use crate::connection::postgres::ProfileChanges;
use crate::session::{ConnectionProfile, ConnectionTier, Session};
use crate::ui::connections::open_connection_dialog;

pub(crate) struct ConnectionOverview {
    session: Entity<Session>,
    dock: WeakEntity<DockArea>,
    focus: FocusHandle,
    selected: Option<String>,
    editing: bool,
    saving: bool,
    error: Option<String>,
    name: Entity<InputState>,
    address: Entity<InputState>,
    password: Entity<InputState>,
    tier: ConnectionTier,
    disable_tls: bool,
    clear_password: bool,
    show_separator: bool,
    _group_subscription: Option<Subscription>,
    _session_subscription: Subscription,
}

impl ConnectionOverview {
    pub(crate) fn new(
        session: Entity<Session>,
        dock: Entity<DockArea>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let selected = session
            .read(cx)
            .profiles()
            .first()
            .map(|profile| profile.id().to_owned());
        let subscription = cx.observe(&session, |this, session, cx| {
            if this.selected.is_none() {
                this.selected = session
                    .read(cx)
                    .profiles()
                    .first()
                    .map(|profile| profile.id().to_owned());
            }
            cx.notify();
        });
        Self {
            session,
            dock: dock.downgrade(),
            focus: cx.focus_handle(),
            selected,
            editing: false,
            saving: false,
            error: None,
            name: cx.new(|cx| InputState::new(window, cx)),
            address: cx.new(|cx| InputState::new(window, cx)),
            password: cx.new(|cx| InputState::new(window, cx).masked(true)),
            tier: ConnectionTier::Local,
            disable_tls: false,
            clear_password: false,
            show_separator: false,
            _group_subscription: None,
            _session_subscription: subscription,
        }
    }

    fn start_edit(
        &mut self,
        profile: ConnectionProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.name.update(cx, |input, cx| {
            input.set_value(profile.name().to_owned(), window, cx)
        });
        self.address.update(cx, |input, cx| {
            input.set_value(
                profile
                    .url_env()
                    .or_else(|| profile.saved_url())
                    .unwrap_or("")
                    .to_owned(),
                window,
                cx,
            )
        });
        self.password
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.tier = profile.tier();
        self.disable_tls = profile.disable_tls();
        self.clear_password = false;
        self.error = None;
        self.editing = true;
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(id) = self.selected.clone() else {
            return;
        };
        let task = self.session.read(cx).begin_edit_connection(
            &id,
            ProfileChanges {
                name: self.name.read(cx).value().to_string(),
                address: self.address.read(cx).value().to_string(),
                password: self.password.read(cx).value().to_string(),
                clear_password: self.clear_password,
                tier: self.tier,
                disable_tls: self.disable_tls,
            },
        );
        let task = match task {
            Ok(task) => task,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = task
                .await
                .unwrap_or_else(|_| Err("Could not save the connection.".into()));
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok((profiles, id)) => {
                        this.session.update(cx, |session, cx| {
                            session.finish_edit_connection(profiles, &id, cx)
                        });
                        this.password
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        this.editing = false;
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl EventEmitter<PanelEvent> for ConnectionOverview {}
impl Focusable for ConnectionOverview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl BasePanel for ConnectionOverview {
    fn panel_name(&self) -> &'static str {
        "ConnectionOverview"
    }
    fn closable(&self, _: &App) -> bool {
        !self.saving
    }
    fn on_added_to(&mut self, group: WeakEntity<TabGroup>, _: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = group.upgrade() else { return };
        let id = PanelId::from(cx.entity().entity_id());
        self._group_subscription = Some(cx.observe(&group, move |this, group, cx| {
            let group = group.read(cx);
            let show = group
                .panels()
                .iter()
                .position(|panel| panel.panel_id(cx) == id)
                .is_some_and(|ix| ix > 0 && ix != group.active_ix() && ix - 1 != group.active_ix());
            if this.show_separator != show {
                this.show_separator = show;
                cx.notify();
            }
        }));
    }
    fn set_active(&mut self, _: bool, _: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
    }
}
impl Panel for ConnectionOverview {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dock = self.dock.clone();
        let panel = cx.entity();
        let middle_dock = dock.clone();
        let middle_panel = panel.clone();
        let saving = self.saving;
        div()
            .mx(px(-12.))
            .px(px(12.))
            .h_full()
            .relative()
            .flex()
            .gap_2()
            .items_center()
            .when(self.show_separator, |tab| {
                tab.child(
                    div()
                        .absolute()
                        .left_1()
                        .top_2()
                        .bottom_2()
                        .w(px(1.))
                        .bg(cx.theme().border),
                )
            })
            .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                if saving {
                    return;
                }
                cx.stop_propagation();
                let _ = middle_dock.update(cx, |dock, cx| {
                    dock.remove_panel(middle_panel.clone(), window, cx)
                });
            })
            .child(IconName::Database)
            .child("Connections")
            .child(
                Button::new("close-connections")
                    .icon(IconName::Close)
                    .ghost()
                    .xsmall()
                    .accessibility_label("Close connections")
                    .tooltip("Close connections")
                    .disabled(self.saving)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let _ = dock
                            .update(cx, |dock, cx| dock.remove_panel(panel.clone(), window, cx));
                    }),
            )
    }
    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for ConnectionOverview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = self.session.read(cx);
        let profiles = session.profiles().to_vec();
        let active = session.active_connection_id().map(str::to_owned);
        let selected = self
            .selected
            .as_ref()
            .and_then(|id| profiles.iter().find(|p| p.id() == id))
            .cloned();
        let loading = session.profiles_loading();
        let selected_tier = match self.tier {
            ConnectionTier::Local => 0,
            ConnectionTier::Staging => 1,
            ConnectionTier::Production => 2,
        };
        div().size_full().flex().min_w_0().min_h_0().bg(cx.theme().background)
            .child(div().w_64().flex_shrink_0().h_full().border_r_1().border_color(cx.theme().border).flex().flex_col()
                .child(div().px_3().py_2().flex().items_center().justify_between()
                    .child(div().font_bold().child("Connections"))
                    .child(Button::new("add-connection").small().ghost().icon(IconName::Plus).accessibility_label("Add connection").tooltip("Add connection").disabled(self.editing || self.saving)
                        .on_click(cx.listener(|this, _, window, cx| open_connection_dialog(this.session.clone(), window, cx)))))
                .child(div().id("connection-list").flex_1().min_h_0().overflow_y_scroll().px_2()
                    .when(loading, |list| list.child(div().px_2().py_2().text_sm().text_color(cx.theme().muted_foreground).child("Loading connections…")))
                    .when(!loading && profiles.is_empty(), |list| list.child(div().px_2().py_2().text_sm().text_color(cx.theme().muted_foreground).child("No saved connections")))
                    .children(profiles.iter().map(|profile| {
                        let id = profile.id().to_owned();
                        let selected = self.selected.as_deref() == Some(id.as_str());
                        let status = if !profile.is_configured() { "Unavailable" } else if active.as_deref() == Some(id.as_str()) { "Connected" } else { profile.tier().label() };
                        Button::new(format!("connection-row-{id}")).ghost().selected(selected).disabled(self.editing || self.saving)
                            .w_full().h_auto().justify_start().px_2().py_2()
                            .accessibility_label(format!("{} · {status}", profile.name()))
                            .child(div().flex().flex_col().items_start().min_w_0()
                                .child(div().text_sm().truncate().child(profile.name().to_owned()))
                                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(status)))
                            .on_click(cx.listener(move |this, _, _, cx| { this.selected = Some(id.clone()); this.error = None; cx.notify(); }))
                    }))))
            .child(div().flex_1().min_w_0().min_h_0().id("connection-details").overflow_y_scroll().p_4()
                .when_some(selected, |view, profile| {
                    let is_env = profile.url_env().is_some();
                    let has_password = profile.has_saved_password();
                    let is_active = active.as_deref() == Some(profile.id());
                    view.child(div().flex().items_center().gap_2().child(div().text_lg().font_bold().child(profile.name().to_owned())).child(div().flex_1())
                        .when(!self.editing, |row| row
                            .child(Button::new("edit-connection").small().label("Edit").on_click({ let profile = profile.clone(); cx.listener(move |this, _, window, cx| this.start_edit(profile.clone(), window, cx)) }))
                            .child(Button::new("connect-profile").small().primary().label(if is_active { "Connected" } else { "Connect" }).disabled(is_active || !profile.is_configured()).on_click({ let id = profile.id().to_owned(); cx.listener(move |this, _, _, cx| this.session.update(cx, |session, cx| session.select_connection(&id, cx))) }))))
                    .when(self.editing, |view| view
                        .child(Form::new()
                            .child(Field::new().label("Name").required(true).child(Input::new(&self.name).aria_label("Connection name").disabled(self.saving)))
                            .child(Field::new().label(if is_env { "URL environment variable" } else { "PostgreSQL URL" }).required(true)
                                .description(if is_env { "The URL and any credentials are read from this environment variable." } else { "Enter the password separately from the URL." })
                                .child(Input::new(&self.address).aria_label(if is_env { "URL environment variable" } else { "PostgreSQL URL" }).disabled(self.saving)))
                            .when(!is_env, |form| form.child(Field::new().label("Password")
                                .description(if has_password { "Leave blank to keep the saved password." } else { "Optional. Stored in the system keyring." })
                                .child(Input::new(&self.password).aria_label("New password").content_type(InputContentType::Password).disabled(self.saving)))
                                .when(has_password, |form| form.child(Field::new().label_indent(false).child(Checkbox::new("remove-password").label("Remove saved password").checked(self.clear_password).disabled(self.saving).on_change(cx.listener(|this, value, _, cx| { this.clear_password = *value; cx.notify(); }))))))
                            .child(Field::new().label("Environment").description("Production blocks editing and SQL execution.")
                                .child(RadioGroup::horizontal("edit-connection-tier").children(["Local", "Staging", "Production"]).selected_index(Some(selected_tier)).disabled(self.saving)
                                    .on_change(cx.listener(|this, ix, _, cx| { this.tier = match *ix { 0 => ConnectionTier::Local, 1 => ConnectionTier::Staging, _ => ConnectionTier::Production }; if this.tier != ConnectionTier::Local { this.disable_tls = false; } cx.notify(); }))))
                            .when(self.tier == ConnectionTier::Local, |form| form.child(Field::new().label_indent(false).description("Without TLS, credentials and data are sent unencrypted.").child(Checkbox::new("edit-disable-tls").label("Disable TLS").checked(self.disable_tls).disabled(self.saving).on_change(cx.listener(|this, value, _, cx| { this.disable_tls = *value; cx.notify(); }))))))
                        .child(div().flex().gap_2().py_3().child(Button::new("save-profile").primary().label(if self.saving { "Saving…" } else { "Save changes" }).disabled(self.saving).on_click(cx.listener(|this, _, window, cx| this.save(window, cx))))
                            .child(Button::new("cancel-profile").ghost().label("Cancel").disabled(self.saving).on_click(cx.listener(|this, _, window, cx| { this.password.update(cx, |input, cx| input.set_value("", window, cx)); this.editing = false; this.error = None; cx.notify(); }))))
                        .when_some(self.error.clone(), |view, error| view.child(div().id("connection-edit-error").role(Role::Alert).text_sm().text_color(cx.theme().danger).child(error))))
                    .when(!self.editing, |view| view.child(div().flex().flex_col().gap_3().py_4().text_sm()
                        .child(detail("Environment", profile.tier().label()))
                        .child(detail(if is_env { "URL environment variable" } else { "PostgreSQL URL" }, profile.url_env().or_else(|| profile.saved_url()).unwrap_or("Unavailable")))
                        .child(detail("TLS", if profile.disable_tls() { "Disabled" } else { "Verify server certificate" }))
                        .child(detail("Password", if is_env { "Provided by environment" } else if has_password { "Saved in system keyring" } else { "Not saved" }))
                        .when(!profile.is_configured(), |details| details.child(div().text_color(cx.theme().danger).child("Connection URL is missing or invalid.")))))
                })
                .when(self.selected.is_none(), |view| view.child(div().text_sm().text_color(cx.theme().muted_foreground).child("Select a connection or add one to get started."))))
    }
}

fn detail(label: &'static str, value: &str) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().font_bold().child(label))
        .child(value.to_owned())
}

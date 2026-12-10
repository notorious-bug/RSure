//! `DS::MenuItem`, `DS::Menu`, `DS::Popover` and `DS::Dialog`.

use super::{button::Button, disclosure::Disclosure, simple::opts_setters};
use crate::{
    context,
    html::{Attrs, Html, button_to, class_names, content_tag, escape, link_to, random_hex8},
    i18n::t,
    icons::Icon,
    shared::ruler,
};

// ---------------------------------------------------------------- MenuItem

#[derive(Clone, Debug)]
pub struct MenuItem {
    variant: String,
    text: Option<String>,
    icon: Option<String>,
    href: Option<String>,
    method: String,
    destructive: bool,
    confirm: Option<String>,
    frame: Option<String>,
    roving: bool,
    selected: Option<bool>,
    opts: Attrs,
}

impl MenuItem {
    /// `link`, `button` or `divider`.
    pub fn new(variant: &str) -> Self {
        assert!(
            ["link", "button", "divider"].contains(&variant),
            "Invalid variant: {variant}"
        );
        MenuItem {
            variant: variant.into(),
            text: None,
            icon: None,
            href: None,
            method: "post".into(),
            destructive: false,
            confirm: None,
            frame: None,
            roving: true,
            selected: None,
            opts: Attrs::new(),
        }
    }

    opts_setters!();

    pub fn text(mut self, text: &str) -> Self {
        self.text = Some(text.into());
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn href(mut self, href: &str) -> Self {
        self.href = Some(href.into());
        self
    }

    /// HTTP method of a `button` item; `delete` also makes the item destructive.
    pub fn method(mut self, method: &str) -> Self {
        self.method = method.to_lowercase();
        self
    }

    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    pub fn confirm(mut self, confirm: &str) -> Self {
        self.confirm = Some(confirm.into());
        self
    }

    pub fn frame(mut self, frame: &str) -> Self {
        self.frame = Some(frame.into());
        self
    }

    pub fn roving(mut self, roving: bool) -> Self {
        self.roving = roving;
        self
    }

    /// Makes the item a `menuitemradio` with a check gutter.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self
    }

    fn is_destructive(&self) -> bool {
        self.method == "delete" || self.destructive
    }

    pub fn render(&self) -> Html {
        if self.variant == "divider" {
            return Html(format!(
                "<div role=\"separator\">{}</div>",
                ruler(Some("my-1"))
            ));
        }
        let color = if self.is_destructive() {
            "destructive"
        } else {
            "default"
        };
        let mut inner = String::new();
        if let Some(selected) = self.selected {
            inner.push_str("<span class=\"flex items-center justify-center w-5 h-5 shrink-0\" aria-hidden=\"true\">");
            if selected {
                inner.push_str(&Icon::new("check").color(color).render().0);
            }
            inner.push_str("</span>");
        }
        if let Some(icon) = &self.icon {
            inner.push_str(&Icon::new(icon).color(color).render().0);
        }
        inner.push_str(&format!(
            "<span class=\"{}\">{}</span>",
            class_names([
                "text-sm",
                if self.is_destructive() {
                    "text-destructive"
                } else {
                    "text-primary"
                }
            ]),
            escape(self.text.as_deref().unwrap_or(""))
        ));
        let inner = Html(inner);

        let mut opts = self.opts.clone();
        if let Some(confirm) = self.confirm.as_deref().filter(|c| !c.is_empty()) {
            opts = opts.data("turbo_confirm", confirm);
        }
        if let Some(frame) = self.frame.as_deref().filter(|f| !f.is_empty()) {
            opts = opts.data("turbo_frame", frame);
        }
        if self.roving {
            opts = opts.except("role").except("tabindex");
        }
        let mut attrs = Attrs::new()
            .set(
                "class",
                class_names([
                    "flex items-center gap-2 p-2 rounded-md w-full focus-ring",
                    if self.is_destructive() {
                        "hover:bg-red-tint-5 theme-dark:hover:bg-red-tint-10"
                    } else {
                        "hover:bg-container-hover"
                    },
                ]),
            )
            .merge(opts);
        if self.roving {
            attrs = attrs
                .set(
                    "role",
                    if self.selected.is_some() {
                        "menuitemradio"
                    } else {
                        "menuitem"
                    },
                )
                .set("tabindex", "-1");
            if let Some(selected) = self.selected {
                attrs = attrs.aria("checked", selected);
            }
        }
        let href = self.href.as_deref().unwrap_or("");
        let wrapped = if self.variant == "button" {
            button_to(href, &self.method, &attrs, &inner)
        } else {
            link_to(href, &attrs, &inner)
        };
        Html(format!("<div class=\"px-1\" role=\"none\">{wrapped}</div>"))
    }
}

// ---------------------------------------------------------------- trigger buttons

/// The `button` slot of Menu and Popover: a `DS::Button`, or custom content in a `<button>`.
#[derive(Clone, Debug)]
pub enum Trigger {
    Button(Button),
    Custom { attrs: Attrs, content: Html },
}

impl Trigger {
    fn render(self, target_key: &str, aria: Attrs) -> Html {
        match self {
            Trigger::Button(button) => {
                let mut button = button.data(target_key, "button");
                for name in aria.names().map(str::to_string).collect::<Vec<_>>() {
                    if let Some(value) = aria.get(&name) {
                        button.b.opts = button.b.opts.set(&name, value);
                    }
                }
                button.render()
            }
            Trigger::Custom { attrs, content } => {
                let mut attrs = attrs.data(target_key, "button").merge(aria);
                if !attrs.has("type") {
                    attrs = attrs.set("type", "button");
                }
                content_tag("button", &attrs, &content)
            }
        }
    }
}

// ---------------------------------------------------------------- Menu

#[derive(Clone, Debug)]
pub struct Menu {
    variant: String,
    placement: String,
    offset: i32,
    icon_vertical: bool,
    no_padding: bool,
    testid: Option<String>,
    mobile_fullwidth: bool,
    max_width: Option<String>,
    max_height: Option<String>,
    menu_id: String,
    button: Option<Trigger>,
    items: Vec<MenuItem>,
}

impl Default for Menu {
    fn default() -> Self {
        Self::new()
    }
}

impl Menu {
    pub fn new() -> Self {
        Menu {
            variant: "icon".into(),
            placement: "bottom-end".into(),
            offset: 12,
            icon_vertical: false,
            no_padding: false,
            testid: None,
            mobile_fullwidth: true,
            max_width: None,
            max_height: None,
            menu_id: format!("menu-{}", random_hex8()),
            button: None,
            items: Vec::new(),
        }
    }

    /// `icon`, `icon_sm` or `button`.
    pub fn variant(mut self, variant: &str) -> Self {
        assert!(
            ["icon", "icon_sm", "button"].contains(&variant),
            "Invalid variant: {variant}. DS::Menu is for action lists only; use DS::Popover for mixed content."
        );
        self.variant = variant.into();
        self
    }

    pub fn placement(mut self, placement: &str) -> Self {
        self.placement = placement.into();
        self
    }

    pub fn offset(mut self, offset: i32) -> Self {
        self.offset = offset;
        self
    }

    pub fn icon_vertical(mut self) -> Self {
        self.icon_vertical = true;
        self
    }

    pub fn no_padding(mut self) -> Self {
        self.no_padding = true;
        self
    }

    pub fn testid(mut self, testid: &str) -> Self {
        self.testid = Some(testid.into());
        self
    }

    pub fn mobile_fullwidth(mut self, on: bool) -> Self {
        self.mobile_fullwidth = on;
        self
    }

    pub fn max_width(mut self, width: &str) -> Self {
        self.max_width = Some(width.into());
        self
    }

    pub fn max_height(mut self, height: &str) -> Self {
        self.max_height = Some(height.into());
        self
    }

    /// The `button` slot, used by the `button` variant.
    pub fn button(mut self, trigger: Trigger) -> Self {
        self.button = Some(trigger);
        self
    }

    pub fn item(mut self, item: MenuItem) -> Self {
        self.items.push(item);
        self
    }

    pub fn render(&self) -> Html {
        let attrs = Attrs::new()
            .data("controller", "DS--menu")
            .data("DS__menu_placement_value", &self.placement)
            .data("DS__menu_offset_value", self.offset)
            .data("DS__menu_mobile_fullwidth_value", self.mobile_fullwidth)
            .data_opt("testid", self.testid.as_ref());
        let aria = Attrs::new()
            .aria("haspopup", "menu")
            .aria("expanded", "false")
            .aria("controls", &self.menu_id);
        let trigger = if self.variant == "button" {
            self.button
                .clone()
                .map(|t| t.render("DS__menu_target", aria))
                .unwrap_or_default()
        } else {
            let size = if self.variant == "icon_sm" {
                "sm"
            } else {
                "md"
            };
            let mut button = Button::new()
                .variant("icon")
                .size(size)
                .icon(if self.icon_vertical {
                    "more-vertical"
                } else {
                    "more-horizontal"
                })
                .data("DS__menu_target", "button");
            for name in ["aria-haspopup", "aria-expanded", "aria-controls"] {
                button.b.opts = button.b.opts.set(name, aria.get(name).unwrap_or(""));
            }
            button.render()
        };
        let mut items = String::new();
        for item in &self.items {
            items.push_str(&item.render().0);
        }
        let inner_attrs = Attrs::new()
            .set(
                "class",
                class_names([
                    if self.no_padding { "" } else { "py-1" },
                    if self.max_height.is_some() {
                        "overflow-y-auto"
                    } else {
                        ""
                    },
                ]),
            )
            .set_opt(
                "style",
                self.max_height.as_ref().map(|h| format!("max-height: {h}")),
            );
        let panel_attrs = Attrs::new()
            .set(
                "class",
                "mx-auto min-w-[200px] shadow-border-lg bg-container rounded-lg",
            )
            .set_opt(
                "style",
                self.max_width.as_ref().map(|w| format!("max-width: {w}")),
            );
        let panel = content_tag(
            "div",
            &panel_attrs,
            &content_tag("div", &inner_attrs, &Html(items)),
        );
        let inner = format!(
            "{trigger}<div id=\"{}\" data-DS--menu-target=\"content\" class=\"fixed px-2 lg:px-0 max-w-full hidden z-50\" role=\"menu\">{panel}</div>",
            escape(&self.menu_id)
        );
        content_tag("div", &attrs, &Html(inner))
    }
}

// ---------------------------------------------------------------- Popover

#[derive(Clone, Debug)]
pub struct Popover {
    variant: String,
    placement: String,
    offset: i32,
    icon: String,
    no_padding: bool,
    testid: Option<String>,
    mobile_fullwidth: bool,
    max_width: Option<String>,
    aria_label: Option<String>,
    frame_id: Option<String>,
    frame_src: Option<String>,
    panel_id: String,
    button: Option<Trigger>,
    header: Option<Html>,
    custom_content: Html,
    avatar: Html,
}

impl Default for Popover {
    fn default() -> Self {
        Self::new()
    }
}

impl Popover {
    pub fn new() -> Self {
        Popover {
            variant: "icon".into(),
            placement: "bottom-end".into(),
            offset: 12,
            icon: "more-horizontal".into(),
            no_padding: false,
            testid: None,
            mobile_fullwidth: true,
            max_width: None,
            aria_label: None,
            frame_id: None,
            frame_src: None,
            panel_id: format!("popover-{}", random_hex8()),
            button: None,
            header: None,
            custom_content: Html::default(),
            avatar: Html::default(),
        }
    }

    /// `icon`, `button` or `avatar`.
    pub fn variant(mut self, variant: &str) -> Self {
        assert!(
            ["icon", "button", "avatar"].contains(&variant),
            "Invalid variant: {variant}"
        );
        self.variant = variant.into();
        self
    }

    pub fn placement(mut self, placement: &str) -> Self {
        self.placement = placement.into();
        self
    }

    pub fn offset(mut self, offset: i32) -> Self {
        self.offset = offset;
        self
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = icon.into();
        self
    }

    pub fn no_padding(mut self) -> Self {
        self.no_padding = true;
        self
    }

    pub fn testid(mut self, testid: &str) -> Self {
        self.testid = Some(testid.into());
        self
    }

    pub fn mobile_fullwidth(mut self, on: bool) -> Self {
        self.mobile_fullwidth = on;
        self
    }

    pub fn max_width(mut self, width: &str) -> Self {
        self.max_width = Some(width.into());
        self
    }

    pub fn aria_label(mut self, label: &str) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    /// The panel's content is a `<turbo-frame>` the controller fetches on first open.
    pub fn lazy_frame(mut self, frame_id: &str, frame_src: &str) -> Self {
        self.frame_id = Some(frame_id.into());
        self.frame_src = Some(frame_src.into());
        self
    }

    /// Sets only the frame id; `render` panics unless `frame_src` is set too.
    pub fn frame_id(mut self, frame_id: &str) -> Self {
        self.frame_id = Some(frame_id.into());
        self
    }

    pub fn frame_src(mut self, frame_src: &str) -> Self {
        self.frame_src = Some(frame_src.into());
        self
    }

    pub fn button(mut self, trigger: Trigger) -> Self {
        self.button = Some(trigger);
        self
    }

    pub fn header(mut self, header: Html) -> Self {
        self.header = Some(header);
        self
    }

    pub fn custom_content(mut self, content: Html) -> Self {
        self.custom_content = content;
        self
    }

    /// The avatar shown by the `avatar` variant (Sure renders `settings/user_avatar` here).
    pub fn avatar(mut self, avatar: Html) -> Self {
        self.avatar = avatar;
        self
    }

    pub fn panel_id(&self) -> &str {
        &self.panel_id
    }

    pub fn render(&self) -> Html {
        assert!(
            self.frame_id.is_some() == self.frame_src.is_some(),
            "frame_id and frame_src must be given together"
        );
        let attrs = Attrs::new()
            .data("controller", "DS--popover")
            .data("DS__popover_placement_value", &self.placement)
            .data("DS__popover_offset_value", self.offset)
            .data("DS__popover_mobile_fullwidth_value", self.mobile_fullwidth)
            .data_opt("DS__popover_frame_id_value", self.frame_id.as_ref())
            .data_opt("DS__popover_frame_src_value", self.frame_src.as_ref())
            .data_opt("testid", self.testid.as_ref());
        let aria = Attrs::new()
            .aria("haspopup", "dialog")
            .aria("expanded", "false")
            .aria("controls", &self.panel_id);
        let trigger_label = self
            .aria_label
            .clone()
            .or_else(|| (self.variant == "avatar").then(|| t("ds.popover.avatar_default_label")));
        let trigger = match self.variant.as_str() {
            "icon" => {
                let mut button = Button::new()
                    .variant("icon")
                    .icon(&self.icon)
                    .data("DS__popover_target", "button");
                if let Some(label) = &trigger_label {
                    button = button.aria("label", label);
                }
                for name in ["aria-haspopup", "aria-expanded", "aria-controls"] {
                    button.b.opts = button.b.opts.set(name, aria.get(name).unwrap_or(""));
                }
                button.render()
            }
            "button" => self
                .button
                .clone()
                .map(|t| t.render("DS__popover_target", aria.clone()))
                .unwrap_or_default(),
            _ => Html(format!(
                "<button type=\"button\" data-DS--popover-target=\"button\" class=\"inline-flex items-center justify-center w-9 h-9 pointer-coarse:w-11 pointer-coarse:h-11 cursor-pointer rounded-full focus-ring\" aria-label=\"{}\" aria-haspopup=\"dialog\" aria-expanded=\"false\" aria-controls=\"{}\"><div class=\"w-9 h-9\">{}</div></button>",
                escape(trigger_label.as_deref().unwrap_or("")),
                escape(&self.panel_id),
                self.avatar
            )),
        };
        let body = if self.frame_src.is_some() {
            content_tag(
                "div",
                &Attrs::new().data("DS__popover_target", "frame"),
                &Html::default(),
            )
        } else {
            self.custom_content.clone()
        };
        let body_attrs = Attrs::new().set("class", if self.no_padding { "" } else { "py-1" });
        let panel_attrs = Attrs::new()
            .set(
                "class",
                "mx-auto min-w-[200px] shadow-border-lg bg-container rounded-lg",
            )
            .set_opt(
                "style",
                self.max_width.as_ref().map(|w| format!("max-width: {w}")),
            );
        let header = self
            .header
            .as_ref()
            .map(|h| format!("<div class=\"border-b border-tertiary\">{h}</div>"))
            .unwrap_or_default();
        let panel = content_tag(
            "div",
            &panel_attrs,
            &Html(format!(
                "{header}{}",
                content_tag("div", &body_attrs, &body)
            )),
        );
        let inner = format!(
            "{trigger}<div id=\"{}\" data-DS--popover-target=\"content\" class=\"fixed px-2 lg:px-0 max-w-full hidden z-50\">{panel}</div>",
            escape(&self.panel_id)
        );
        content_tag("div", &attrs, &Html(inner))
    }
}

// ---------------------------------------------------------------- Dialog

#[derive(Clone, Debug, Default)]
pub struct DialogHeader {
    title: Option<String>,
    subtitle: Option<String>,
    custom_header: bool,
    opts: Attrs,
    content: Option<Html>,
}

impl DialogHeader {
    pub fn new() -> Self {
        Self::default()
    }

    opts_setters!();

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn subtitle(mut self, subtitle: &str) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// Leaves out the close button, for a header that brings its own.
    pub fn custom_header(mut self) -> Self {
        self.custom_header = true;
        self
    }

    pub fn content(mut self, content: Html) -> Self {
        self.content = Some(content);
        self
    }
}

#[derive(Clone, Debug)]
pub struct Dialog {
    variant: String,
    auto_open: bool,
    reload_on_close: bool,
    width: String,
    frame: Option<String>,
    disable_frame: bool,
    content_class: Option<String>,
    disable_click_outside: bool,
    responsive: bool,
    scrollable: bool,
    heading_level: u8,
    title_id: String,
    opts: Attrs,
    header: Option<DialogHeader>,
    body: Option<Html>,
    actions: Vec<Html>,
    sections: Vec<Html>,
    content: Html,
}

impl Default for Dialog {
    fn default() -> Self {
        Self::new()
    }
}

impl Dialog {
    pub fn new() -> Self {
        Dialog {
            variant: "modal".into(),
            auto_open: true,
            reload_on_close: false,
            width: "md".into(),
            frame: None,
            disable_frame: false,
            content_class: None,
            disable_click_outside: false,
            responsive: false,
            scrollable: true,
            heading_level: 2,
            title_id: format!("dialog-title-{}", random_hex8()),
            opts: Attrs::new(),
            header: None,
            body: None,
            actions: Vec::new(),
            sections: Vec::new(),
            content: Html::default(),
        }
    }

    opts_setters!();

    /// `modal` or `drawer`.
    pub fn variant(mut self, variant: &str) -> Self {
        self.variant = variant.into();
        self
    }

    pub fn auto_open(mut self, on: bool) -> Self {
        self.auto_open = on;
        self
    }

    pub fn reload_on_close(mut self, on: bool) -> Self {
        self.reload_on_close = on;
        self
    }

    /// `sm`, `md`, `lg`, `full` or `expanded`.
    pub fn width(mut self, width: &str) -> Self {
        self.width = width.into();
        self
    }

    pub fn frame(mut self, frame: &str) -> Self {
        self.frame = Some(frame.into());
        self
    }

    pub fn disable_frame(mut self) -> Self {
        self.disable_frame = true;
        self
    }

    pub fn content_class(mut self, class: &str) -> Self {
        self.content_class = Some(class.into());
        self
    }

    pub fn disable_click_outside(mut self, on: bool) -> Self {
        self.disable_click_outside = on;
        self
    }

    pub fn responsive(mut self) -> Self {
        self.responsive = true;
        self
    }

    pub fn scrollable(mut self, on: bool) -> Self {
        self.scrollable = on;
        self
    }

    /// 1 to 6; panics otherwise, like Sure's `ArgumentError`.
    pub fn heading_level(mut self, level: u8) -> Self {
        assert!(
            (1..=6).contains(&level),
            "heading_level must be an Integer between 1 and 6, got: {level}"
        );
        self.heading_level = level;
        self
    }

    pub fn header(mut self, header: DialogHeader) -> Self {
        self.header = Some(header);
        self
    }

    /// The id the dialog's title carries, and that `aria-labelledby` points at (`title_id`).
    pub fn title_id(&self) -> &str {
        &self.title_id
    }

    pub fn body(mut self, body: Html) -> Self {
        self.body = Some(body);
        self
    }

    /// An action button. `cancel` closes the dialog.
    pub fn action(mut self, button: Button, cancel: bool) -> Self {
        let button = if cancel {
            button
                .attr("type", "button")
                .data("action", "DS--dialog#close")
        } else {
            button
        };
        self.actions.push(button.render());
        self
    }

    /// A collapsible section in the body (`with_section`).
    pub fn section(mut self, title: &str, content: Html) -> Self {
        self.sections.push(
            Disclosure::new()
                .title(title)
                .align("right")
                .content(content)
                .render(),
        );
        self
    }

    /// Extra content between the body and the actions.
    pub fn content(mut self, content: Html) -> Self {
        self.content = content;
        self
    }

    pub fn frame_name(&self) -> &str {
        self.frame.as_deref().unwrap_or(&self.variant)
    }

    fn drawer(&self) -> bool {
        self.variant == "drawer"
    }

    /// The header's close button, for custom headers.
    pub fn close_button(&self) -> Html {
        let label = t("ds.dialog.close");
        Button::new()
            .variant("icon")
            .size("sm")
            .class("ml-auto shrink-0")
            .icon("x")
            .attr("title", &label)
            .aria("label", &label)
            .data("action", "DS--dialog#close")
            .render()
    }

    fn header_html(&self, header: &DialogHeader) -> Html {
        let mut top = String::new();
        if let Some(title) = &header.title {
            let level = self.heading_level;
            let attrs = Attrs::new().set("id", &self.title_id).set(
                "class",
                class_names([
                    "font-medium text-primary",
                    if self.drawer() { "text-lg" } else { "" },
                ]),
            );
            top.push_str(&content_tag(&format!("h{level}"), &attrs, &Html::text(title)).0);
        }
        if !header.custom_header {
            top.push_str(&self.close_button().0);
        }
        let mut out = format!("<div class=\"flex items-center justify-between gap-2\">{top}</div>");
        if let Some(subtitle) = &header.subtitle {
            out.push_str(&format!(
                "<p class=\"text-sm text-secondary\">{}</p>",
                escape(subtitle)
            ));
        }
        if let Some(content) = &header.content {
            out.push_str(&content.0);
        }
        let attrs = Attrs::new()
            .set("class", "px-4 flex flex-col gap-2")
            .merge(header.opts.clone());
        content_tag("header", &attrs, &Html(out))
    }

    fn merged_opts(&self) -> Attrs {
        let mut attrs = self.opts.clone();
        let controller = attrs.get("data-controller").map(str::to_string);
        let action = attrs.get("data-action").map(str::to_string);
        let mut ctl = "DS--dialog hotkey".to_string();
        if let Some(c) = controller {
            ctl = format!("{ctl} {c}");
        }
        let mut act = "pointerdown->DS--dialog#trackPress pointercancel->DS--dialog#clearPress click->DS--dialog#clickOutside".to_string();
        if let Some(a) = action {
            act = format!("{act} {a}");
        }
        attrs = attrs
            .set("data-controller", ctl)
            .data("DS__dialog_auto_open_value", self.auto_open)
            .data("DS__dialog_reload_on_close_value", self.reload_on_close)
            .data(
                "DS__dialog_disable_click_outside_value",
                self.disable_click_outside,
            )
            .set("data-action", act)
            .data("hotkey", "esc:DS--dialog#close");
        if context::turbo_frame_request_id().as_deref() == Some(self.frame_name()) {
            attrs = attrs.data("turbo_temporary", true);
        }
        attrs
    }

    pub fn render(&self) -> Html {
        let width = match self.width.as_str() {
            "sm" => "lg:max-w-[300px]",
            "lg" => "lg:max-w-[700px]",
            "full" => "lg:max-w-full",
            "expanded" => "lg:!w-[96vw] max-w-[1650px]",
            _ => "lg:max-w-[550px]",
        };
        let outer_variant = if self.responsive {
            "items-center justify-center lg:items-end lg:justify-end"
        } else if self.drawer() {
            "items-end justify-end"
        } else {
            "items-center justify-center"
        };
        let inner_variant = if self.responsive {
            "max-h-full lg:h-full lg:w-[550px]".to_string()
        } else if self.drawer() {
            "lg:w-[550px] h-full".to_string()
        } else {
            class_names(["max-h-full", width])
        };
        let mut body = format!(
            "<div class=\"{}\">",
            class_names([
                "grow py-4 space-y-4 flex flex-col",
                if self.scrollable { "overflow-auto" } else { "" }
            ])
        );
        if let Some(header) = &self.header {
            body.push_str(&self.header_html(header).0);
        }
        if let Some(content) = &self.body {
            body.push_str(&format!("<div class=\"px-4 grow\">{content}"));
            if !self.sections.is_empty() {
                body.push_str("<div class=\"space-y-4\">");
                for section in &self.sections {
                    body.push_str(&section.0);
                }
                body.push_str("</div>");
            }
            body.push_str("</div>");
        }
        body.push_str(&self.content.0);
        body.push_str("</div>");
        if !self.actions.is_empty() {
            body.push_str("<div class=\"flex items-center gap-2 justify-end p-4\">");
            for action in &self.actions {
                body.push_str(&action.0);
            }
            body.push_str("</div>");
        }
        let inner_attrs = Attrs::new()
            .set(
                "class",
                class_names([
                    "flex flex-col bg-container rounded-xl shadow-border-xs mx-3 lg:mx-0 w-full",
                    &inner_variant,
                    self.content_class.as_deref().unwrap_or(""),
                ]),
            )
            .data("DS__dialog_target", "content");
        let inner = content_tag("div", &inner_attrs, &Html(body));
        let outer = content_tag(
            "div",
            &Attrs::new().set("class", class_names(["flex h-full w-full", outer_variant])),
            &inner,
        );
        let dialog_attrs = Attrs::new()
            .set(
                "class",
                format!(
                    "w-full h-full bg-transparent text-primary backdrop:bg-overlay pt-[env(safe-area-inset-top)] pb-[env(safe-area-inset-bottom)] {}",
                    if self.drawer() || self.responsive { "lg:p-3" } else { "lg:p-1" }
                ),
            )
            .set("role", "dialog")
            .aria("modal", "true")
            .aria("labelledby", &self.title_id)
            .merge(self.merged_opts());
        let dialog = content_tag("dialog", &dialog_attrs, &outer);
        if self.disable_frame {
            content_tag("div", &Attrs::new(), &dialog)
        } else {
            content_tag(
                "turbo-frame",
                &Attrs::new().set("id", self.frame_name()),
                &dialog,
            )
        }
    }
}

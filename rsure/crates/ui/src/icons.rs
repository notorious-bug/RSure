//! The `icon` helper of Sure's `ApplicationHelper` over `lucide-rails` 0.7.3: Lucide's stripped
//! SVG bodies are embedded, wrapped in the same `<svg>` tag the gem writes.

use std::{collections::HashMap, sync::LazyLock};

use crate::html::{Attrs, Html, class_names};

static LUCIDE: &str = include_str!("../icons/lucide-0.7.3.bin");

static ICONS: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    LUCIDE
        .split('\0')
        .filter_map(|entry| entry.split_once(','))
        .collect()
});

const FALLBACK: &str = "key";

/// Options of Sure's `icon(key, size:, color:, custom:, class:, **opts)`.
#[derive(Clone, Debug)]
pub struct Icon {
    pub name: String,
    pub size: String,
    pub color: String,
    pub custom: bool,
    pub as_button: bool,
    pub class: Option<String>,
    pub attrs: Attrs,
}

impl Icon {
    pub fn new(name: impl Into<String>) -> Self {
        Icon {
            name: name.into(),
            size: "md".into(),
            color: "default".into(),
            custom: false,
            as_button: false,
            class: None,
            attrs: Attrs::new(),
        }
    }

    pub fn size(mut self, size: &str) -> Self {
        self.size = size.into();
        self
    }

    pub fn color(mut self, color: &str) -> Self {
        self.color = color.into();
        self
    }

    pub fn custom(mut self, custom: bool) -> Self {
        self.custom = custom;
        self
    }

    /// Renders an icon-only `DS::Button` instead of a bare svg.
    pub fn as_button(mut self, as_button: bool) -> Self {
        self.as_button = as_button;
        self
    }

    pub fn class(mut self, class: &str) -> Self {
        self.class = Some(class.into());
        self
    }

    pub fn attrs(mut self, attrs: Attrs) -> Self {
        self.attrs = attrs;
        self
    }

    pub fn render(&self) -> Html {
        let key = self.name.trim().to_lowercase();
        let classes = class_names([
            "shrink-0",
            size_class(&self.size),
            color_class(&self.color),
            self.class.as_deref().unwrap_or(""),
        ]);
        if self.custom {
            return custom_svg(&key, &classes, &self.attrs);
        }
        if self.as_button {
            let mut button = crate::ds::button::Button::new()
                .variant("icon")
                .icon(&key)
                .size(&self.size)
                .attr("type", "button");
            if let Some(class) = &self.class {
                button = button.class(class);
            }
            for name in self.attrs.names().map(str::to_string).collect::<Vec<_>>() {
                if let Some(value) = self.attrs.get(&name) {
                    button = button.attr(&name, value);
                }
            }
            return button.render();
        }
        let body = ICONS
            .get(key.as_str())
            .or_else(|| ICONS.get(FALLBACK))
            .copied()
            .unwrap_or("");
        // lucide-rails' defaults come first, then the caller's options.
        let attrs = Attrs::new()
            .set("aria-hidden", "true")
            .set("width", "24")
            .set("height", "24")
            .set("viewBox", "0 0 24 24")
            .set("fill", "none")
            .set("stroke", "currentColor")
            .set("stroke-width", "2")
            .set("stroke-linecap", "round")
            .set("stroke-linejoin", "round")
            .set("class", classes)
            .merge(self.attrs.clone());
        Html(format!("<svg{attrs}>{body}</svg>"))
    }
}

/// `icon(name)` with Sure's defaults.
pub fn icon(name: &str) -> Html {
    Icon::new(name).render()
}

/// `icon(name, size: ..., color: ...)`.
pub fn icon_sized(name: &str, size: &str, color: &str) -> Html {
    Icon::new(name).size(size).color(color).render()
}

fn size_class(size: &str) -> &'static str {
    match size {
        "xs" => "w-3 h-3",
        "sm" => "w-4 h-4",
        "md" => "w-5 h-5",
        "lg" => "w-6 h-6",
        "xl" => "w-7 h-7",
        "2xl" => "w-8 h-8",
        _ => "",
    }
}

fn color_class(color: &str) -> &'static str {
    match color {
        "default" => "text-secondary",
        "white" => "text-inverse",
        "success" => "text-success",
        "warning" => "text-warning",
        "destructive" => "text-destructive",
        "info" => "text-info",
        "current" => "text-current",
        _ => "",
    }
}

/// `inline_svg_tag("name.svg", class: ...)`: the image file with the class added to its `<svg>`.
fn custom_svg(key: &str, classes: &str, attrs: &Attrs) -> Html {
    let Some(url) = crate::assets::asset_path(&format!("{key}.svg")) else {
        return Html::default();
    };
    let Some(bytes) = crate::assets::asset_bytes(&url) else {
        return Html::default();
    };
    let svg = String::from_utf8_lossy(bytes);
    let extra = Attrs::new().set("class", classes).merge(attrs.clone());
    match svg.find("<svg") {
        Some(start) => {
            let mut out = svg[start..].to_string();
            out.insert_str(4, &extra.to_string());
            Html(out)
        }
        None => Html::default(),
    }
}

/// Every Lucide icon name, for icon pickers.
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<_> = ICONS.keys().copied().collect();
    names.sort_unstable();
    names
}

//! `DS::Buttonish`: the variants, sizes and class rules `DS::Button` and `DS::Link` share.

use crate::html::{Attrs, class_names};

struct Variant {
    container: &'static str,
    icon: &'static str,
}

fn variant_data(variant: &str) -> Option<Variant> {
    let (container, icon) = match variant {
        "primary" => (
            "text-inverse bg-inverse hover:bg-inverse-hover disabled:bg-gray-500 theme-dark:disabled:bg-gray-400",
            "text-inverse",
        ),
        "secondary" => (
            "text-primary bg-gray-200 theme-dark:bg-gray-700 hover:bg-gray-300 theme-dark:hover:bg-gray-600 disabled:bg-gray-200 theme-dark:disabled:bg-gray-600",
            "text-primary",
        ),
        "accent" => (
            "text-link button-bg-accent hover:button-bg-accent-hover disabled:button-bg-disabled",
            "text-link",
        ),
        "destructive" => (
            "text-inverse button-bg-destructive hover:button-bg-destructive-hover disabled:bg-red-200 theme-dark:disabled:bg-red-600",
            "text-inverse",
        ),
        "outline" => (
            "text-primary border border-secondary bg-transparent hover:bg-surface-hover",
            "text-secondary",
        ),
        "outline_muted" => (
            "text-secondary hover:text-primary border border-secondary hover:border-primary bg-transparent",
            "text-secondary",
        ),
        "outline_destructive" => (
            "text-destructive border border-secondary bg-transparent hover:bg-container-inset-hover",
            "text-secondary",
        ),
        "ghost" => (
            "text-primary bg-transparent hover:bg-container-inset-hover",
            "text-secondary",
        ),
        "icon" => ("hover:bg-container-inset-hover", "text-secondary"),
        "icon_inverse" => ("bg-inverse hover:bg-inverse-hover", "text-inverse"),
        _ => return None,
    };
    Some(Variant { container, icon })
}

struct Size {
    container: &'static str,
    icon_container: &'static str,
    radius: &'static str,
    text: &'static str,
}

fn size_data(size: &str) -> Size {
    match size {
        "sm" => Size {
            container: "px-2 py-1",
            icon_container: "items-center justify-center w-7 h-7 pointer-coarse:w-11 pointer-coarse:h-11",
            radius: "rounded-md",
            text: "text-sm",
        },
        "lg" => Size {
            container: "px-4 py-3",
            icon_container: "items-center justify-center w-12 h-12",
            radius: "rounded-xl",
            text: "text-base",
        },
        _ => Size {
            container: "px-3 py-2",
            icon_container: "items-center justify-center w-9 h-9 pointer-coarse:w-11 pointer-coarse:h-11",
            radius: "rounded-lg",
            text: "text-sm",
        },
    }
}

#[derive(Clone, Debug)]
pub struct Buttonish {
    pub variant: String,
    pub size: String,
    pub href: Option<String>,
    pub icon: Option<String>,
    pub icon_custom: bool,
    pub icon_position_right: bool,
    pub text: Option<String>,
    pub full_width: bool,
    pub extra_classes: Option<String>,
    pub frame: Option<String>,
    pub opts: Attrs,
    /// Used by `DS::Link` to add the `default` variant.
    pub(crate) link: bool,
}

impl Buttonish {
    pub fn new(link: bool) -> Self {
        Buttonish {
            variant: "primary".into(),
            size: "md".into(),
            href: None,
            icon: None,
            icon_custom: false,
            icon_position_right: false,
            text: None,
            full_width: false,
            extra_classes: None,
            frame: None,
            opts: Attrs::new(),
            link,
        }
    }

    fn variant_data(&self) -> Variant {
        if self.link && self.variant == "default" {
            return Variant {
                container: "text-link underline underline-offset-2 hover:no-underline focus-ring",
                icon: "text-secondary",
            };
        }
        variant_data(&self.variant).unwrap_or(Variant {
            container: "",
            icon: "",
        })
    }

    pub fn icon_only(&self) -> bool {
        self.variant == "icon"
            || self.variant == "icon_inverse"
            || (self.icon.as_deref().is_some_and(|i| !i.is_empty())
                && self.text.as_deref().is_none_or(|t| t.trim().is_empty()))
    }

    pub fn container_size_classes(&self) -> &'static str {
        if self.link && self.variant == "default" {
            return "";
        }
        let size = size_data(&self.size);
        if self.icon_only() {
            size.icon_container
        } else {
            size.container
        }
    }

    fn merged_base_classes(&self) -> String {
        let extra = self.extra_classes.as_deref().unwrap_or("");
        let has_display_override = extra
            .split_whitespace()
            .any(|c| c == "hidden" || c == "flex");
        let has_radius_override = extra.split_whitespace().any(|c| c == "rounded-full");
        class_names([
            if has_display_override {
                ""
            } else {
                "inline-flex"
            },
            "items-center gap-1",
            if has_radius_override {
                ""
            } else {
                size_data(&self.size).radius
            },
            extra,
        ])
    }

    pub fn container_classes(&self) -> String {
        class_names([
            "font-medium whitespace-nowrap focus-ring disabled:cursor-not-allowed aria-disabled:cursor-not-allowed aria-disabled:opacity-50",
            &self.merged_base_classes(),
            if self.full_width {
                "w-full justify-center"
            } else {
                ""
            },
            self.container_size_classes(),
            if self.icon_only() {
                ""
            } else {
                size_data(&self.size).text
            },
            self.variant_data().container,
        ])
    }

    pub fn icon_color(&self) -> &'static str {
        match self.variant.as_str() {
            "primary" | "icon_inverse" => "white",
            "destructive" | "outline_destructive" => "destructive",
            "accent" | "outline_muted" => "current",
            _ => "default",
        }
    }

    pub fn icon_classes(&self) -> &'static str {
        self.variant_data().icon
    }
}

/// Setters shared by `Button` and `Link`, both of which hold a `Buttonish` in `b`.
macro_rules! buttonish_setters {
    () => {
        pub fn variant(mut self, variant: &str) -> Self {
            self.b.variant = variant.replace('-', "_").to_lowercase();
            self
        }
        pub fn size(mut self, size: &str) -> Self {
            self.b.size = size.into();
            self
        }
        pub fn href(mut self, href: &str) -> Self {
            self.b.href = Some(href.into());
            self
        }
        pub fn text(mut self, text: &str) -> Self {
            self.b.text = Some(text.into());
            self
        }
        pub fn icon(mut self, icon: &str) -> Self {
            self.b.icon = Some(icon.into());
            self
        }
        pub fn icon_custom(mut self, custom: bool) -> Self {
            self.b.icon_custom = custom;
            self
        }
        pub fn icon_right(mut self) -> Self {
            self.b.icon_position_right = true;
            self
        }
        pub fn full_width(mut self) -> Self {
            self.b.full_width = true;
            self
        }
        pub fn class(mut self, class: &str) -> Self {
            self.b.extra_classes = Some(class.into());
            self
        }
        pub fn frame(mut self, frame: &str) -> Self {
            self.b.frame = Some(frame.into());
            self
        }
        /// Any other attribute: `id`, `title`, `target`, ...
        pub fn attr(mut self, name: &str, value: impl std::fmt::Display) -> Self {
            self.b.opts = self.b.opts.set(name, value);
            self
        }
        pub fn flag(mut self, name: &str) -> Self {
            self.b.opts = self.b.opts.flag(name, true);
            self
        }
        pub fn data(mut self, key: &str, value: impl std::fmt::Display) -> Self {
            self.b.opts = self.b.opts.data(key, value);
            self
        }
        pub fn aria(mut self, key: &str, value: impl std::fmt::Display) -> Self {
            self.b.opts = self.b.opts.aria(key, value);
            self
        }
    };
}
pub(crate) use buttonish_setters;

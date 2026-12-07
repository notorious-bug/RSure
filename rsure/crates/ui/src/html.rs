//! Rails' tag helpers for Rust: escaping, attribute hashes (`data:`, `aria:`), `class_names`,
//! `content_tag`, `link_to` and `button_to`. Components build markup with these so open-ended
//! options (`**opts`) come out exactly as Rails writes them.

use std::fmt;

use crate::context;

/// Markup that is already escaped. Askama writes it as is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Html(pub String);

impl askama::filters::HtmlSafe for Html {}

impl fmt::Display for Html {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Html {
    /// Trusted markup (Rails' `html_safe`).
    pub fn raw(s: impl Into<String>) -> Self {
        Html(s.into())
    }

    /// Escapes plain text.
    pub fn text(s: impl AsRef<str>) -> Self {
        Html(escape(s.as_ref()))
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<Html> for String {
    fn from(h: Html) -> String {
        h.0
    }
}

/// `ERB::Util.html_escape`.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// `class_names` / `token_list`: splits every part on whitespace, drops blanks and repeats.
pub fn class_names<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for part in parts {
        for token in part.split_whitespace() {
            if !seen.contains(&token) {
                seen.push(token);
            }
        }
    }
    seen.join(" ")
}

/// Eight random hex characters, as `SecureRandom.hex(4)` in component ids.
pub fn random_hex8() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

/// `cond.then_some(class)` for `class_names(...)` lists.
pub fn when(cond: bool, class: &str) -> &str {
    if cond { class } else { "" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Str(String),
    /// `disabled="disabled"` style boolean attribute.
    Flag,
}

/// An ordered attribute list with Rails' tag-helper rules: `data` and `aria` keys are
/// dasherized, `nil` values are left out, boolean attributes repeat their name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attrs(Vec<(String, Value)>);

impl Attrs {
    pub fn new() -> Self {
        Self::default()
    }

    fn put(&mut self, name: String, value: Value) {
        if let Some(slot) = self.0.iter_mut().find(|(n, _)| *n == name) {
            slot.1 = value;
        } else {
            self.0.push((name, value));
        }
    }

    /// `name: value`, e.g. `id`, `role`, `style`, `title`.
    pub fn set(mut self, name: &str, value: impl fmt::Display) -> Self {
        self.put(name.to_string(), Value::Str(value.to_string()));
        self
    }

    /// Sets the attribute only when the value is present.
    pub fn set_opt(self, name: &str, value: Option<impl fmt::Display>) -> Self {
        match value {
            Some(v) => self.set(name, v),
            None => self,
        }
    }

    /// A boolean attribute such as `disabled` or `open`; absent when `on` is false.
    pub fn flag(mut self, name: &str, on: bool) -> Self {
        if on {
            self.put(name.to_string(), Value::Flag);
        }
        self
    }

    /// `data: { key: value }` (`key_name` becomes `data-key-name`).
    pub fn data(mut self, key: &str, value: impl fmt::Display) -> Self {
        self.put(
            format!("data-{}", key.replace('_', "-")),
            Value::Str(value.to_string()),
        );
        self
    }

    pub fn data_opt(self, key: &str, value: Option<impl fmt::Display>) -> Self {
        match value {
            Some(v) => self.data(key, v),
            None => self,
        }
    }

    /// `aria: { key: value }`.
    pub fn aria(mut self, key: &str, value: impl fmt::Display) -> Self {
        self.put(
            format!("aria-{}", key.replace('_', "-")),
            Value::Str(value.to_string()),
        );
        self
    }

    pub fn aria_opt(self, key: &str, value: Option<impl fmt::Display>) -> Self {
        match value {
            Some(v) => self.aria(key, v),
            None => self,
        }
    }

    /// Adds every attribute of `other`, replacing same-named ones.
    pub fn merge(mut self, other: Attrs) -> Self {
        for (n, v) in other.0 {
            self.put(n, v);
        }
        self
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| match v {
                Value::Str(s) => Some(s.as_str()),
                Value::Flag => None,
            })
    }

    pub fn remove(&mut self, name: &str) -> Option<String> {
        let i = self.0.iter().position(|(n, _)| n == name)?;
        match self.0.remove(i).1 {
            Value::Str(s) => Some(s),
            Value::Flag => Some(name.to_string()),
        }
    }

    /// The attributes without `name` (`opts.except(:class)`).
    pub fn except(&self, name: &str) -> Attrs {
        Attrs(self.0.iter().filter(|(n, _)| n != name).cloned().collect())
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(n, _)| n == name)
    }

    /// Appends to an existing value, space separated (`data-controller`, `data-action`).
    pub fn append(mut self, name: &str, value: &str) -> Self {
        match self.get(name) {
            Some(existing) if !existing.is_empty() => {
                let joined = format!("{existing} {value}");
                self.put(name.to_string(), Value::Str(joined));
            }
            _ => self.put(name.to_string(), Value::Str(value.to_string())),
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(n, _)| n.as_str())
    }
}

impl fmt::Display for Attrs {
    /// ` name="value"` for each attribute, with a leading space before each.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (name, value) in &self.0 {
            match value {
                Value::Str(v) => write!(f, " {name}=\"{}\"", escape(v))?,
                Value::Flag => write!(f, " {name}=\"{name}\"")?,
            }
        }
        Ok(())
    }
}

impl askama::filters::HtmlSafe for Attrs {}

/// `content_tag(name, content, attrs)`.
pub fn content_tag(name: &str, attrs: &Attrs, content: &Html) -> Html {
    Html(format!("<{name}{attrs}>{content}</{name}>"))
}

/// `link_to(href, attrs) { content }`.
pub fn link_to(href: &str, attrs: &Attrs, content: &Html) -> Html {
    let attrs = attrs.clone().set("href", href);
    content_tag("a", &attrs, content)
}

/// `button_to(href, method:, ...) { content }`: a one-button form that carries the CSRF token.
/// `button_attrs` land on the `<button>`.
pub fn button_to(href: &str, method: &str, button_attrs: &Attrs, content: &Html) -> Html {
    let method = method.to_ascii_lowercase();
    let form_method = if method == "get" { "get" } else { "post" };
    let mut out = format!(
        "<form class=\"button_to\" method=\"{form_method}\" action=\"{}\">",
        escape(href)
    );
    if !matches!(method.as_str(), "get" | "post") {
        out.push_str(&format!(
            "<input type=\"hidden\" name=\"_method\" value=\"{}\" />",
            escape(&method)
        ));
    }
    let attrs = if button_attrs.has("type") {
        button_attrs.clone()
    } else {
        button_attrs.clone().set("type", "submit")
    };
    out.push_str(&content_tag("button", &attrs, content).0);
    if method != "get"
        && let Some(token) = context::csrf_token()
    {
        out.push_str(&format!(
            "<input type=\"hidden\" name=\"authenticity_token\" value=\"{}\" autocomplete=\"off\" />",
            escape(&token)
        ));
    }
    out.push_str("</form>");
    Html(out)
}

/// `hidden_field_tag name, value`.
pub fn hidden_field_tag(name: &str, value: &str) -> Html {
    Html(format!(
        "<input type=\"hidden\" name=\"{}\" value=\"{}\" autocomplete=\"off\" />",
        escape(name),
        escape(value)
    ))
}

/// Turns an options hash value into the `Display` an attribute wants: `true` becomes `"true"`.
pub fn bool_str(b: bool) -> &'static str {
    if b { "true" } else { "false" }
}

/// `Hash#to_query`: `key=value` pairs sorted by key and CGI-escaped, joined with `&`.
pub fn to_query(params: &[(String, String)]) -> String {
    fn cgi_escape(s: &str) -> String {
        let mut out = String::new();
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    out.push(b as char)
                }
                b' ' => out.push('+'),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }
    let mut pairs: Vec<_> = params
        .iter()
        .map(|(k, v)| (cgi_escape(k), cgi_escape(v)))
        .collect();
    pairs.sort();
    pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

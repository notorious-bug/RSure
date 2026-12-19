//! Rails-style nested form parameters (`rule[conditions_attributes][0][value]`,
//! `rule[actions_attributes][0][value][]`) parsed into a tree, as `ActionController::Parameters`
//! reads them.

/// A submitted value: a string, a list (`name[]`) or a map (`name[key]`), in submission order.
#[derive(Debug, Clone, PartialEq)]
pub enum Param {
    Scalar(String),
    List(Vec<String>),
    Map(Vec<(String, Param)>),
}

impl Param {
    pub fn get(&self, key: &str) -> Option<&Param> {
        match self {
            Param::Map(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn scalar(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Param::Scalar(value) => Some(value),
            _ => None,
        }
    }

    /// The list under `key`: a `key[]` list, or a single scalar read as a one-item list.
    pub fn list(&self, key: &str) -> Option<Vec<String>> {
        match self.get(key)? {
            Param::List(values) => Some(values.clone()),
            Param::Scalar(value) => Some(vec![value.clone()]),
            Param::Map(_) => None,
        }
    }

    pub fn entries(&self) -> &[(String, Param)] {
        match self {
            Param::Map(entries) => entries,
            _ => &[],
        }
    }
}

/// Splits `a[b][c][]` into `["a", "b", "c", ""]`: the empty last segment marks a list.
fn segments(name: &str) -> Vec<String> {
    let Some(open) = name.find('[') else {
        return vec![name.to_string()];
    };
    let mut parts = vec![name[..open].to_string()];
    let mut rest = &name[open..];
    while let Some(stripped) = rest.strip_prefix('[') {
        let Some(close) = stripped.find(']') else {
            break;
        };
        parts.push(stripped[..close].to_string());
        rest = &stripped[close + 1..];
    }
    parts
}

fn insert(map: &mut Vec<(String, Param)>, path: &[String], value: &str) {
    let Some((head, tail)) = path.split_first() else {
        return;
    };
    if tail.is_empty() {
        set(map, head, Param::Scalar(value.to_string()));
        return;
    }
    if tail.len() == 1 && tail[0].is_empty() {
        match map.iter_mut().find(|(name, _)| name == head) {
            Some((_, Param::List(values))) => values.push(value.to_string()),
            Some((_, slot)) => *slot = Param::List(vec![value.to_string()]),
            None => map.push((head.clone(), Param::List(vec![value.to_string()]))),
        }
        return;
    }
    let position = map.iter().position(|(name, _)| name == head);
    let index = match position {
        Some(index) => index,
        None => {
            map.push((head.clone(), Param::Map(Vec::new())));
            map.len() - 1
        }
    };
    if !matches!(map[index].1, Param::Map(_)) {
        map[index].1 = Param::Map(Vec::new());
    }
    if let Param::Map(inner) = &mut map[index].1 {
        insert(inner, tail, value);
    }
}

fn set(map: &mut Vec<(String, Param)>, key: &str, value: Param) {
    match map.iter_mut().find(|(name, _)| name == key) {
        Some((_, slot)) => *slot = value,
        None => map.push((key.to_string(), value)),
    }
}

/// The whole submission as one map.
pub fn parse(fields: &[(String, String)]) -> Param {
    let mut root = Vec::new();
    for (name, value) in fields {
        insert(&mut root, &segments(name), value);
    }
    Param::Map(root)
}

/// `ActiveModel::Type::Boolean`: false for `0`, `false`, `f`, `off` and a blank value.
pub fn boolean(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "0" | "false" | "f" | "off" | "no" | "n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn nested_attributes_keep_their_submission_order() {
        let params = parse(&fields(&[
            ("rule[name]", "Groceries"),
            ("rule[conditions_attributes][2][value]", "b"),
            ("rule[conditions_attributes][1][value]", "a"),
            (
                "rule[conditions_attributes][1][sub_conditions_attributes][0][value]",
                "s",
            ),
        ]));
        let rule = params.get("rule").expect("rule map");
        assert_eq!(rule.scalar("name"), Some("Groceries"));
        let conditions = rule.get("conditions_attributes").expect("conditions");
        let keys: Vec<_> = conditions
            .entries()
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(keys, ["2", "1"]);
        let first = conditions.get("1").expect("condition 1");
        assert_eq!(
            first
                .get("sub_conditions_attributes")
                .and_then(|subs| subs.get("0"))
                .and_then(|sub| sub.scalar("value")),
            Some("s")
        );
    }

    #[test]
    fn a_trailing_empty_segment_is_a_list() {
        let params = parse(&fields(&[
            ("rule[actions_attributes][0][value][]", ""),
            ("rule[actions_attributes][0][value][]", "t1"),
            ("rule[actions_attributes][0][value][]", "t2"),
        ]));
        let action = params
            .get("rule")
            .and_then(|rule| rule.get("actions_attributes"))
            .and_then(|actions| actions.get("0"))
            .expect("action");
        assert_eq!(
            action.list("value"),
            Some(vec![String::new(), "t1".into(), "t2".into()])
        );
    }

    #[test]
    fn booleans_follow_active_model() {
        assert!(boolean("1"));
        assert!(boolean("true"));
        assert!(!boolean("0"));
        assert!(!boolean(""));
    }
}

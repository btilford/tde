//! The documented default config: `tde config example` (story tde-config-init).
//!
//! The YAML is written by hand from a walk of the JSON Schema, not through a
//! serializer, because a serializer drops comments. Each key gets its doc comment (the
//! `///` on the config type, which schemars puts in the schema as `description`), then
//! the key and its default. Strings are always double-quoted (decision 51).
//!
//! A key with no default value (an unset option) is written commented out, as is a
//! section of which every key is unset, so the file documents it without setting it.
//! The result always loads to exactly [`Config::default`].
//!
//! [`Config::example_preserving`] does the same walk with the keys of an existing file
//! put back, which is `tde config init --preserve`.

use std::path::Path;

use serde_json::{Map, Value};

use crate::config::{Config, ConfigError, strict_options};

/// The URL in the `yaml-language-server` modeline. It is the `url` of
/// `schema/schemastore-entry.json`, a placeholder until the schema has a public home;
/// change both together.
pub const SCHEMA_URL: &str = "https://example.com/tde/schema/config.schema.json";

impl Config {
    /// The documented config at its defaults, as YAML text.
    pub fn example() -> String {
        render(None)
    }

    /// The documented config with the keys of `text` (one `config.yaml`, never merged
    /// with its drop-ins) put back over the defaults. A key the file sets keeps its
    /// value, even when that equals the default; every other key is at its default.
    ///
    /// `text` goes through the strict loader first, so a file with unknown or
    /// duplicate keys is an error naming the line and column, and nothing is merged.
    /// The result is checked to load to the same config as `text`.
    pub fn example_preserving(text: &str, path: &Path) -> Result<String, ConfigError> {
        let parsed = Config::parse(text, path)?;
        // Which keys the file sets comes from the text; what they are set to comes from
        // the typed config. A number-looking plain scalar such as `1.10` is a string
        // to the types and a number to an untyped reader, so values never come from
        // the text.
        let user = if text
            .lines()
            .all(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
        {
            Value::Object(Map::new())
        } else {
            // Read for keys only, so a `.inf` or `.nan` that the typed loader
            // accepts must not fail here.
            let mut options = strict_options();
            options.non_finite_float_policy = serde_saphyr::NonFiniteFloatPolicy::PassThrough;
            let keys: Keys = serde_saphyr::from_str_with_options(text, options).map_err(|e| {
                ConfigError::Merge {
                    message: format!("{}: cannot re-read: {e}", path.display()),
                }
            })?;
            let typed = serde_json::to_value(&parsed).unwrap_or(Value::Null);
            prune(&typed, &keys)
        };
        let out = render(Some(&user));
        match Config::parse(&out, path) {
            Ok(back) if back == parsed => Ok(out),
            other => Err(ConfigError::Merge {
                message: format!(
                    "{}: re-rendering would change the config ({}); nothing was written. \
                     Please report this.",
                    path.display(),
                    other.err().map_or_else(
                        || "it loads to different values".to_owned(),
                        |e| e.to_string()
                    )
                ),
            }),
        }
    }
}

/// The keys a YAML text sets, at every depth, and nothing of their values.
enum Keys {
    /// A scalar (or null).
    Leaf,
    Map(std::collections::BTreeMap<String, Keys>),
    /// One entry per element, so a list entry's own keys are known too.
    Seq(Vec<Keys>),
}

impl<'de> serde::Deserialize<'de> for Keys {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{MapAccess, SeqAccess, Visitor};
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Keys;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("any YAML value")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Keys, A::Error> {
                let mut m = std::collections::BTreeMap::new();
                while let Some((k, v)) = a.next_entry::<String, Keys>()? {
                    m.insert(k, v);
                }
                Ok(Keys::Map(m))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Keys, A::Error> {
                let mut items = Vec::new();
                while let Some(k) = a.next_element::<Keys>()? {
                    items.push(k);
                }
                Ok(Keys::Seq(items))
            }
            fn visit_bool<E>(self, _: bool) -> Result<Keys, E> {
                Ok(Keys::Leaf)
            }
            fn visit_i64<E>(self, _: i64) -> Result<Keys, E> {
                Ok(Keys::Leaf)
            }
            fn visit_u64<E>(self, _: u64) -> Result<Keys, E> {
                Ok(Keys::Leaf)
            }
            fn visit_f64<E>(self, _: f64) -> Result<Keys, E> {
                Ok(Keys::Leaf)
            }
            fn visit_str<E>(self, _: &str) -> Result<Keys, E> {
                Ok(Keys::Leaf)
            }
            fn visit_unit<E>(self) -> Result<Keys, E> {
                Ok(Keys::Leaf)
            }
            fn visit_none<E>(self) -> Result<Keys, E> {
                Ok(Keys::Leaf)
            }
            fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<Keys, D2::Error> {
                <Keys as serde::Deserialize>::deserialize(d)
            }
        }
        d.deserialize_any(V)
    }
}

/// `typed` cut down to the keys the file sets: a mapping the file has is cut key by
/// key, and a list element by element; anything else is taken whole. A key `typed` does not serialize is left out.
fn prune(typed: &Value, keys: &Keys) -> Value {
    match (typed, keys) {
        (Value::Object(t), Keys::Map(set)) => Value::Object(
            set.iter()
                .filter_map(|(k, sub)| Some((k.clone(), prune(t.get(k)?, sub))))
                .collect(),
        ),
        (Value::Array(t), Keys::Seq(set)) if t.len() == set.len() => {
            Value::Array(t.iter().zip(set).map(|(v, k)| prune(v, k)).collect())
        }
        _ => typed.clone(),
    }
}

/// The example text, over `user` when given.
fn render(user: Option<&Value>) -> String {
    let schema = Config::schema();
    let defaults = serde_json::to_value(Config::default()).unwrap_or(Value::Null);
    let mut w = Writer {
        schema: &schema,
        out: String::new(),
    };
    w.out.push_str(&format!(
        "# yaml-language-server: $schema={SCHEMA_URL}\n\
         #\n\
         # tde config: every setting at its default, each explained above it.\n\
         # Written by `tde config example` and `tde config init`. Change what you want and\n\
         # leave the rest, or delete it: a missing key is its default. Lines that start\n\
         # with `# key:` are unset settings; remove the `# ` to set one. Drop-in files in\n\
         # config.d/ are separate and are never written by tde.\n\n"
    ));
    let empty = Map::new();
    let top = Node {
        def: &schema,
        defaults: defaults.as_object().unwrap_or(&empty),
        user: user.and_then(Value::as_object),
    };
    w.section(&top, 0, false, "");
    w.out
}

/// A struct being rendered: its schema, its default values, and the user's.
struct Node<'a, 'n> {
    def: &'a Value,
    defaults: &'n Map<String, Value>,
    user: Option<&'n Map<String, Value>>,
}

struct Writer<'a> {
    schema: &'a Value,
    out: String,
}

impl<'a> Writer<'a> {
    /// Follow `$ref` to its definition.
    fn resolve(&self, node: &'a Value) -> &'a Value {
        node.get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| r.strip_prefix("#/$defs/"))
            .and_then(|name| self.schema.get("$defs")?.get(name))
            .unwrap_or(node)
    }

    /// Whether a struct writes at least one live (not commented-out) key, which is
    /// what keeps it from loading as `null`.
    fn has_values(
        &self,
        def: &'a Value,
        defaults: &Map<String, Value>,
        user: Option<&Map<String, Value>>,
    ) -> bool {
        let Some(props) = def.get("properties").and_then(Value::as_object) else {
            return false;
        };
        let no_keys = Map::new();
        props.iter().any(|(name, prop)| {
            let child = self.resolve(prop);
            let dv = defaults.get(name);
            let uv = user.and_then(|u| u.get(name));
            if child.get("properties").is_some() && !uv.is_some_and(|v| !v.is_object()) {
                self.has_values(
                    child,
                    dv.and_then(Value::as_object).unwrap_or(&no_keys),
                    uv.and_then(Value::as_object),
                )
            } else {
                uv.or(dv).is_some()
            }
        })
    }

    /// The keys of a struct, with their doc comments, one after another.
    fn section(&mut self, node: &Node<'a, '_>, indent: usize, commented: bool, path: &str) {
        let Some(props) = node.def.get("properties").and_then(Value::as_object) else {
            return;
        };
        let no_keys = Map::new();
        for (i, (name, prop)) in props.iter().enumerate() {
            let def = self.resolve(prop);
            let desc = prop
                .get("description")
                .or_else(|| def.get("description"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if indent == 0 && i > 0 {
                self.out.push('\n');
            }
            let dv = node.defaults.get(name);
            let uv = node.user.and_then(|u| u.get(name));
            let is_struct = def.get("properties").is_some() && !uv.is_some_and(|v| !v.is_object());
            let d = dv.and_then(Value::as_object).unwrap_or(&no_keys);
            let u = uv.and_then(Value::as_object);
            // A section of which nothing is set, or a key with no value, is written
            // commented out.
            let off = commented
                || if is_struct {
                    !self.has_values(def, d, u)
                } else {
                    uv.or(dv).is_none()
                };
            let full = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}.{name}")
            };
            self.doc(desc, &enum_values(def), indent, off && indent > 0);
            if let Some((_, ex)) = EXAMPLES.iter().find(|(p, _)| *p == full) {
                self.example(ex, indent, off && indent > 0);
            }
            if is_struct {
                self.line(indent, off, &format!("{}:", key(name)));
                let child = Node {
                    def,
                    defaults: d,
                    user: u,
                };
                self.section(&child, indent + 2, off, &full);
            } else if let Some(v) = uv.or(dv) {
                self.value(name, v, indent, off);
            } else {
                self.line(indent, true, &format!("{}:", key(name)));
            }
        }
    }

    /// `# doc` lines, then a `Values:` line when the type is an enum.
    fn doc(&mut self, desc: &str, values: &[String], indent: usize, commented: bool) {
        // Inside a commented-out section the docs are commented out too, so that
        // removing the leading `# ` from every line there gives valid YAML.
        let pad = if commented {
            format!("# {}", " ".repeat(indent))
        } else {
            " ".repeat(indent)
        };
        for l in desc.lines() {
            if l.trim().is_empty() {
                self.out.push_str(&format!("{pad}#\n"));
            } else {
                self.out.push_str(&format!("{pad}# {l}\n"));
            }
        }
        if !values.is_empty() {
            self.out
                .push_str(&format!("{pad}# Values: {}\n", values.join(", ")));
        }
    }

    /// An `# Example:` block under a key's doc: the key with a value set, commented
    /// as the doc is. Uncommented, it is a valid setting (a test loads each).
    fn example(&mut self, yaml: &str, indent: usize, commented: bool) {
        let pad = if commented {
            format!("# {}", " ".repeat(indent))
        } else {
            " ".repeat(indent)
        };
        self.out.push_str(&format!("{pad}# Example:\n"));
        for l in yaml.lines() {
            self.out.push_str(&format!("{pad}#   {l}\n"));
        }
    }

    /// One line at `indent`; `off` comments it out, keeping the indent after the `# `.
    fn line(&mut self, indent: usize, off: bool, text: &str) {
        let pad = " ".repeat(indent);
        if off {
            self.out.push_str(&format!("# {pad}{text}\n"));
        } else {
            self.out.push_str(&format!("{pad}{text}\n"));
        }
    }

    /// `name: value` and whatever lines the value needs.
    fn value(&mut self, name: &str, v: &Value, indent: usize, commented: bool) {
        let k = key(name);
        let off = commented;
        match v {
            Value::Object(m) if !m.is_empty() => {
                self.line(indent, off, &format!("{k}:"));
                for l in block(v, indent + 2) {
                    self.line(0, off, &l);
                }
            }
            Value::Array(items) if items.iter().any(is_compound) => {
                self.line(indent, off, &format!("{k}:"));
                for l in block(v, indent + 2) {
                    self.line(0, off, &l);
                }
            }
            other => self.line(indent, off, &format!("{k}: {}", inline(other))),
        }
    }
}

/// What a list or map setting looks like filled in, by its dotted path: its default
/// is empty (`[]`, `{}`) or unset, so the file would not show its shape otherwise.
/// Each is the key and a value, as YAML at column 0; `example_settings_load` loads
/// each one, so they cannot drift from the types.
const EXAMPLES: &[(&str, &str)] = &[
    (
        "bookmarks",
        "bookmarks:
  - name: notes
    target: project:example.com/team/notes  # an item id: see `tde snapshot`
    key: n                                  # optional",
    ),
    (
        "groups",
        "groups:
  - name: work
    path: [~/work]                 # checkouts and panes under these directories
    pin: true                      # before every unpinned group
  - name: oss
    repo: [example.com/team/api]   # a remote, a project name or a project id
    tag: [oss]                     # History's tags on the conversation an agent runs
    order: 2",
    ),
    (
        "actions",
        "actions:
  - name: lazygit
    run: lazygit -p {worktree}     # {var}: a simple line only; values go in quoted
    when: {in: repo}               # in, remote, files, kind, state
    key: g                         # prefix a x g, for tde keys export
  - name: review
    run: tuicr {mr}                # no change request: hidden, never run empty
    when: {remote: [github, gitlab]}
    open: split                    # popup (the default) or split
  - name: lines
    run: wc -l \"$TDE_FILE\"         # shell syntax: read \"$TDE_…\", never {file}",
    ),
    (
        "menus",
        "menus:
  portal:                          # also nav and context: your actions only there
    - items: [tde:switch, tde:rename, tde:kill]   # built-ins, and yours by name
    - title: more                  # a heading above this section
      items: [tde:copy-path]       # a built-in not listed is hidden",
    ),
    (
        "keys.normal",
        "normal:
  A: tde:actions   # an extra key
  a: none          # and unbind a default",
    ),
    (
        "keys.insert",
        "insert:
  C-j: tde:down",
    ),
    (
        "hosts",
        "hosts:
  vps:
    ssh: me@vps.example.com        # what ssh is given; default: the name
    profile: vps                   # a tag for the kind of host
  nas: {}                          # reached as `ssh nas`",
    ),
    (
        "layouts",
        "layouts:
  focus:
    panes:
      - {surface: nav, side: left, size: 30}
      - {surface: status, side: bottom}",
    ),
    (
        "lenses",
        "lenses:
  - name: my-hosts
    key: '6'                       # the picker key; optional
    group_by: [host, session]      # headers, then the kind of row
    filter: {hosts: [my-host]}
    layout: list
  - name: my-groups
    group_by: [group, session]     # your `groups:` as headers, sessions under them",
    ),
    (
        "projects.entries",
        "entries:
  - name: notes
    path: ~/notes
    startup_command: nvim .        # typed into a new session's first pane",
    ),
    (
        "observe.sources",
        "sources:
  - name: nginx access log         # unique; shown on its row
    kind: logs                     # logs or metrics
    targets: [api, web]            # offered for these targets; empty: every target
    command: ssh {host} tail -F /var/log/nginx/{target}.log | lnav
    tool: lnav                     # shown at the end of the row",
    ),
    (
        "observe.envs",
        "envs:
  prod:                            # merged under every provider with env: prod
    profile: prod                  # CloudWatch's AWS CLI profile
    region: us-east-1
    project: my-project            # GCP's
    service: /ecs/{target}-{env}   # every kind's; a provider's own key wins
providers:                         # an env here must be some provider's
  - {name: aws-prod, kind: cloudwatch, env: prod}",
    ),
    (
        "observe.providers",
        "providers:
  - name: aws-prod                 # unique; drop-ins replace by name
    kind: cloudwatch               # cloudwatch gcp datadog dash0 elasticsearch opensearch loki azure splunk newrelic
    env: prod                      # shown on its rows; tde observe --env prod
    service: /ecs/{target}-{env}   # the log group; default {target}
    services: {web: /aws/lambda/frontend}   # per target, over service
    profile: prod                  # default: the AWS CLI's
    region: us-east-1
    dashboard_url: https://console.aws.amazon.com/cloudwatch/home#dashboards/dashboard/api-prod
  - name: gcp-prod
    kind: gcp
    env: prod                      # project from observe.envs.prod
  - name: elastic-staging
    kind: elasticsearch
    env: staging
    url: https://es.example.com:9200
    ui_url: https://kibana.example.com   # adds an open-in-Kibana row
    index: logs-*
    auth_env: ES_API_KEY           # the variable's name, never the key
  - name: dash0-prod               # Dash0 (dash0.com), not Datadog
    kind: dash0
    env: prod                      # deployment.environment.name
    region: eu-west-1              # or url:; default: the dash0 CLI's
    dataset: prod-data             # default: the CLI's, else the token's
    metric: http_server_request_duration_seconds_count   # its rate over 1h",
    ),
    ("projects.ignore", "ignore: [scratch-*, \"*-old\"]"),
    ("projects.roots", "roots: [~/src, ~/work]"),
    (
        "tickets.sources",
        "sources:
  - name: notes                    # unique: `tde ticket show --source notes`
    command: ~/bin/md-ticket       # a name on PATH, or a path
    args: [/path/to/notes]         # the id is appended as one more argument
    write: [/path/to/write-ticket] # optional: `tde ticket state` and `comment`
    settings: {team: core}         # TDE_SETTING_TEAM for the scripts; no tokens here
    layout:                        # how the context sidebar lays the ticket out
      groups:
        - {name: planning, label: Planning, position: 1}   # a card
        - {name: review, kind: tab, label: Review, sections: [comments, acceptance]}
      fields: {points: planning, reviewer: review}         # a field into a group",
    ),
    (
        "tickets.id_patterns",
        "id_patterns: ['(?P<id>[A-Z]+-\\d+)']",
    ),
    (
        "views",
        "views:
  agents-list:
    mode: agents                   # all, sessions, agents, projects, bookmarks, history
    layout: single                 # combined, single, bookmarks
    start: normal                  # search, normal
    key: M-a                       # after the prefix, for `tde keys export`",
    ),
];

/// The names a string enum allows, from its `oneOf` of `const`s.
fn enum_values(def: &Value) -> Vec<String> {
    def.get("oneOf")
        .and_then(Value::as_array)
        .map(|arms| {
            arms.iter()
                .filter_map(|a| a.get("const").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn is_compound(v: &Value) -> bool {
    match v {
        Value::Object(m) => !m.is_empty(),
        Value::Array(_) => false,
        _ => false,
    }
}

/// A map key, bare when it cannot be read as anything else.
fn key(k: &str) -> String {
    let bare = !k.is_empty()
        && k.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !matches!(
            k.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n"
        );
    if bare {
        k.to_owned()
    } else {
        Value::String(k.to_owned()).to_string()
    }
}

/// A value on one line. JSON is valid YAML flow syntax, and its strings are the
/// double-quoted kind.
fn inline(v: &Value) -> String {
    match v {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(inline).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(m) if !m.is_empty() => {
            let pairs: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{}: {}", key(k), inline(v)))
                .collect();
            format!("{{{}}}", pairs.join(", "))
        }
        Value::Object(_) => "{}".to_owned(),
        other => other.to_string(),
    }
}

/// A map or a list as block YAML, one entry per line, at `indent`. A list of scalars
/// (or of lists) stays on one line where it appears as a value; here it is a list of
/// maps, each item opening with `- `.
fn block(v: &Value, indent: usize) -> Vec<String> {
    let pad = " ".repeat(indent);
    let mut lines = Vec::new();
    match v {
        Value::Object(m) => {
            // A named entry reads best with its `name` first.
            let first = m.get_key_value("name");
            for (k, child) in first
                .into_iter()
                .chain(m.iter().filter(|(k, _)| *k != "name"))
            {
                let k = key(k);
                match child {
                    Value::Object(inner) if !inner.is_empty() => {
                        lines.push(format!("{pad}{k}:"));
                        lines.extend(block(child, indent + 2));
                    }
                    Value::Array(items) if items.iter().any(is_compound) => {
                        lines.push(format!("{pad}{k}:"));
                        lines.extend(block(child, indent + 2));
                    }
                    other => lines.push(format!("{pad}{k}: {}", inline(other))),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::Object(m) if !m.is_empty() => {
                        let mut inner = block(item, indent + 2);
                        if let Some(first) = inner.first_mut() {
                            *first = format!("{pad}- {}", first.trim_start());
                        }
                        lines.extend(inner);
                    }
                    other => lines.push(format!("{pad}- {}", inline(other))),
                }
            }
        }
        other => lines.push(format!("{pad}{}", inline(other))),
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path() -> &'static Path {
        Path::new("/path/to/config.yaml")
    }

    #[test]
    fn the_example_loads_to_the_defaults() {
        let text = Config::example();
        let got = Config::parse(&text, path()).unwrap_or_else(|e| panic!("{e}\n{text}"));
        assert_eq!(got, Config::default());
    }

    #[test]
    fn the_example_starts_with_the_modeline_and_documents_every_top_level_key() {
        let text = Config::example();
        assert!(
            text.starts_with(&format!("# yaml-language-server: $schema={SCHEMA_URL}\n")),
            "{text}"
        );
        let schema = Config::schema();
        for name in schema["properties"].as_object().expect("props").keys() {
            let at = text
                .find(&format!("\n{name}:"))
                .or_else(|| text.find(&format!("\n# {name}:")))
                .unwrap_or_else(|| panic!("no `{name}` in\n{text}"));
            assert!(
                text[..at]
                    .lines()
                    .last()
                    .is_some_and(|l| l.starts_with('#')),
                "`{name}` has no doc comment above it"
            );
        }
    }

    #[test]
    fn strings_are_quoted() {
        let text = Config::example();
        assert!(text.contains("\nprefix: \"C-b\"") || text.contains("  prefix: \"C-b\""));
    }

    #[test]
    fn example_settings_load() {
        for (path, yaml) in EXAMPLES {
            // The example's key nested under its parents, as the file has it.
            let parents: Vec<&str> = path.split('.').collect();
            let mut text = String::new();
            for (depth, p) in parents[..parents.len() - 1].iter().enumerate() {
                text.push_str(&format!("{}{p}:\n", "  ".repeat(depth)));
            }
            let pad = "  ".repeat(parents.len() - 1);
            for l in yaml.lines() {
                text.push_str(&format!("{pad}{l}\n"));
            }
            let got = Config::parse(&text, self::path());
            assert!(got.is_ok(), "{path}: {got:?}\n{text}");
            assert_ne!(
                got.expect("loads"),
                Config::default(),
                "{path} sets something:\n{text}"
            );
        }
        // Each is in the file, under its key's doc.
        let out = Config::example();
        for (path, yaml) in EXAMPLES {
            let first = yaml.lines().nth(1).unwrap_or(yaml);
            assert!(out.contains(first.trim_end()), "{path} is in the example");
        }
    }

    #[test]
    fn committed_example_is_current() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/config.example.yaml"
        );
        let have = std::fs::read_to_string(path).unwrap_or_default();
        assert!(
            have == Config::example(),
            "docs/config.example.yaml is stale: run `tde config example > docs/config.example.yaml`"
        );
    }

    #[test]
    fn preserving_keeps_set_values_and_adds_the_rest() {
        let old = "icons: ascii\nmouse: true\ntheme:\n  accent: \"#112233\"\n";
        let out = Config::example_preserving(old, path()).expect("renders");
        let got = Config::parse(&out, path()).expect("loads");
        assert_eq!(got, Config::parse(old, path()).expect("old loads"));
        assert!(out.contains("\nicons: \"ascii\""), "{out}");
        assert!(
            out.contains("\nmouse: true"),
            "a set key equal to its default stays set"
        );
        assert!(out.contains("accent: \"#112233\""), "{out}");
        assert!(out.contains("\ndefault_mux: \"tmux\""), "added key: {out}");
    }

    #[test]
    fn preserving_keeps_lists_and_maps() {
        let old = "lenses:\n  - name: mine\n    key: m\n    group_by: [group, session]\n\
                   views:\n  mine:\n    layout: single\n\
                   keys:\n  normal:\n    \"d d\": \"tde:kill\"\n";
        let out = Config::example_preserving(old, path()).expect("renders");
        assert_eq!(
            Config::parse(&out, path()).expect("loads"),
            Config::parse(old, path()).expect("old loads")
        );
    }

    #[test]
    fn preserving_a_rejected_file_names_line_and_column() {
        let err = Config::example_preserving("icons: nerd\ntheme:\n  accnet: red\n", path())
            .expect_err("unknown key");
        assert!(
            err.to_string().starts_with("/path/to/config.yaml:3:3: "),
            "{err}"
        );
        let err = Config::example_preserving("icons: nerd\nicons: ascii\n", path())
            .expect_err("duplicate");
        assert!(err.to_string().contains(":2:1: "), "{err}");
    }

    #[test]
    fn preserving_keeps_number_looking_strings_as_strings() {
        for old in [
            "worktree:\n  path: 1.10\n",
            "projects:\n  ignore: [1e3, 0x10, 012, 1_000, -0, +1]\n",
            "projects:\n  ignore:\n    - 1.10\n    - ok\n",
        ] {
            let out =
                Config::example_preserving(old, path()).unwrap_or_else(|e| panic!("{old:?}: {e}"));
            assert_eq!(
                Config::parse(&out, path()).expect("loads"),
                Config::parse(old, path()).expect("old loads"),
                "{old:?}"
            );
        }
        let out = Config::example_preserving("worktree:\n  path: 1.10\n", path()).expect("ok");
        assert!(out.contains("path: \"1.10\""), "{out}");
    }

    #[test]
    fn preserving_does_not_pin_defaults_inside_list_entries() {
        let old = "tickets:\n  sources:\n    - name: notes\n      command: ~/bin/md-ticket\n\
                   lenses:\n  - name: mine\n    group_by: [host]\n";
        let out = Config::example_preserving(old, path()).expect("ok");
        assert!(!out.contains("timeout"), "{out}");
        assert!(!out.contains("cache_ttl"), "{out}");
        // A lens's `filter.attention`, not `keys.attention` (two spaces deep).
        assert!(
            !out.lines()
                .any(|l| l.starts_with("      ") && l.trim_start().starts_with("attention:")),
            "{out}"
        );
        assert_eq!(
            Config::parse(&out, path()).expect("loads"),
            Config::parse(old, path()).expect("old loads")
        );
        // What the entry does set stays.
        let old = "tickets:\n  sources:\n    - name: notes\n      command: x\n      timeout: 3s\n";
        let out = Config::example_preserving(old, path()).expect("ok");
        assert!(out.contains("timeout: \"3s\""), "{out}");
    }

    #[test]
    fn preserving_accepts_non_finite_floats_the_loader_accepts() {
        for v in [".inf", ".Inf", ".nan", "-.inf"] {
            let old = format!("projects:\n  ignore: [{v}]\n");
            if Config::parse(&old, path()).is_ok() {
                Config::example_preserving(&old, path()).unwrap_or_else(|e| panic!("{v}: {e}"));
            }
        }
    }

    #[test]
    fn a_named_entry_writes_its_name_first() {
        let old = "lenses:\n  - group_by: [host]\n    name: mine\n    key: m\n";
        let out = Config::example_preserving(old, path()).expect("ok");
        assert!(out.contains("  - name: \"mine\"\n"), "{out}");
    }

    #[test]
    fn preserving_an_empty_file_is_the_example() {
        assert_eq!(
            Config::example_preserving("# nothing\n", path()).expect("ok"),
            Config::example()
        );
    }
}

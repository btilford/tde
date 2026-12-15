use std::path::Path;

use super::*;
use crate::config::{Config, ConfigError};

fn parse(text: &str) -> Result<Config, ConfigError> {
    Config::parse(text, Path::new("/path/to/config.yaml"))
}

fn parse_err(text: &str) -> (u64, u64, String) {
    match parse(text) {
        Err(ConfigError::Parse {
            line,
            column,
            message,
            ..
        }) => (line, column, message),
        other => panic!("expected a parse error, got {other:?}"),
    }
}

const TWO: &str = "actions:\n  \
     - name: lazygit\n    \
       run: lazygit\n  \
     - name: review\n    \
       run: tuicr\n";

fn names(sections: &[Section]) -> Vec<Vec<&str>> {
    sections
        .iter()
        .map(|s| s.items.iter().map(String::as_str).collect())
        .collect()
}

#[test]
fn with_no_menus_the_portal_menu_is_the_built_ins_then_every_action() {
    let c = parse(TWO).expect("valid");
    let m = menu(Surface::Portal, &c.menus, &c.actions);
    let mut want: Vec<&str> = PORTAL_MENU.to_vec();
    want.extend(["lazygit", "review"]);
    assert_eq!(names(&m), vec![want]);
    assert_eq!(m[0].title, None, "no heading: drawn as before menus:");
    assert!(names(&menu(Surface::Nav, &c.menus, &c.actions))[0].is_empty());
    assert!(names(&menu(Surface::Context, &c.menus, &c.actions))[0].is_empty());
}

#[test]
fn menu_shorthand_moves_an_action_out_of_the_default_portal_menu() {
    let c = parse(&format!("{TWO}    menu: [nav]\n")).expect("valid");
    let m = menu(Surface::Portal, &c.menus, &c.actions);
    let portal = names(&m);
    assert!(portal[0].contains(&"lazygit"));
    assert!(
        !portal[0].contains(&"review"),
        "menu: [nav] leaves the portal"
    );
    assert_eq!(
        names(&menu(Surface::Nav, &c.menus, &c.actions)),
        vec![vec!["review"]]
    );
    let c = parse(&format!("{TWO}    menu: []\n")).expect("valid");
    assert!(!names(&menu(Surface::Portal, &c.menus, &c.actions))[0].contains(&"review"));
}

#[test]
fn menus_set_the_order_and_sections_and_shorthand_appends_after_them() {
    let c = parse(&format!(
        "{TWO}    menu: [portal, context]\n\
         menus:\n  \
           portal:\n    \
             - items: [lazygit, tde:rename, tde:switch]\n    \
             - title: more\n      \
               items: [tde:kill]\n"
    ))
    .expect("valid");
    let m = menu(Surface::Portal, &c.menus, &c.actions);
    // Hidden: every built-in not listed. Moved: rename before switch. Appended:
    // review, whose menu: names the portal, after what menus: lists.
    assert_eq!(
        names(&m),
        vec![
            vec!["lazygit", "tde:rename", "tde:switch"],
            vec!["tde:kill", "review"]
        ]
    );
    assert_eq!(m[1].title.as_deref(), Some("more"));
    assert_eq!(
        names(&menu(Surface::Context, &c.menus, &c.actions)),
        vec![vec!["review"]]
    );
}

#[test]
fn an_unknown_name_in_menus_names_its_line_and_column() {
    let (line, column, message) = parse_err(&format!(
        "{TWO}menus:\n  portal:\n    - items: [lazygit, nope]\n"
    ));
    assert_eq!((line, column), (8, 24), "{message}");
    assert!(message.contains("menus.portal[0].items[1]"), "{message}");
    assert!(message.contains("no action named \"nope\""), "{message}");
    assert!(message.contains("lazygit, review"), "{message}");
}

#[test]
fn a_built_in_outside_its_surface_or_twice_is_refused() {
    let (line, _, message) =
        parse_err(&format!("{TWO}menus:\n  nav:\n    - items: [tde:rename]\n"));
    assert_eq!(line, 8, "{message}");
    assert!(
        message.contains("not a built-in of the nav menu"),
        "{message}"
    );
    let (_, _, message) = parse_err(&format!(
        "{TWO}menus:\n  portal:\n    - items: [tde:nope]\n"
    ));
    assert!(message.contains("tde:switch, tde:new"), "{message}");
    let (line, _, message) = parse_err(&format!(
        "{TWO}menus:\n  portal:\n    - items: [lazygit]\n    - items:\n      - lazygit\n"
    ));
    assert_eq!(line, 10, "{message}");
    assert!(message.contains("twice"), "{message}");
    assert!(parse(&format!("{TWO}menus:\n  dash:\n    - items: [lazygit]\n")).is_err());
}

#[test]
fn keys_name_actions_per_scope_and_bind_appends_more() {
    let c = parse(&format!(
        "{TWO}    key: r\n    \
             bind: [R, {{key: G, scope: nav}}, {{key: M-r, scope: root}}]\n\
         keys:\n  \
           global: {{g: lazygit}}\n  \
           root: {{M-g: lazygit}}\n  \
           normal: {{G: lazygit, x: tde:kill}}\n  \
           nav: {{z: lazygit, n: nav:toggle}}\n  \
           context: {{l: lazygit}}\n"
    ))
    .expect("valid");
    let b = bindings(&c.keys, &c.actions).expect("valid");
    let got: Vec<(Scope, String, &str, bool)> = b
        .iter()
        .map(|b| (b.scope, b.key.to_string(), b.action.as_str(), b.take))
        .collect();
    assert_eq!(
        got,
        vec![
            (Scope::Global, "g".to_owned(), "lazygit", true),
            (Scope::Root, "M-g".to_owned(), "lazygit", true),
            (Scope::Portal, "G".to_owned(), "lazygit", true),
            (Scope::Nav, "z".to_owned(), "lazygit", true),
            (Scope::Context, "l".to_owned(), "lazygit", true),
            (Scope::Global, "r".to_owned(), "review", false),
            (Scope::Global, "R".to_owned(), "review", false),
            (Scope::Nav, "G".to_owned(), "review", false),
            (Scope::Root, "M-r".to_owned(), "review", false),
        ],
        "keys: first, then each action's key and bind:, built-ins left to the keymaps"
    );
    assert_eq!(b[7].entry, "actions[review].bind[1]");
    assert_eq!(b[0].entry, "keys.global.g");
}

#[test]
fn an_unknown_action_under_keys_names_its_line_and_column() {
    let (line, column, message) = parse_err(&format!("{TWO}keys:\n  global:\n    g: nope\n"));
    assert_eq!((line, column), (8, 8), "{message}");
    assert!(message.contains("keys.global.g"), "{message}");
    assert!(message.contains("no action named \"nope\""), "{message}");
    let (line, _, message) = parse_err(&format!("{TWO}keys:\n  nav:\n    G: nope\n"));
    assert_eq!(line, 8, "{message}");
    let (_, _, message) = parse_err(&format!("{TWO}keys:\n  root:\n    M-g: tde:kill\n"));
    assert!(message.contains("not tde's own"), "{message}");
}

#[test]
fn one_key_one_action_in_a_scope_and_one_key_each() {
    let (line, _, message) = parse_err(&format!(
        "{TWO}    bind: [g]\nkeys:\n  global:\n    g: lazygit\n"
    ));
    assert_eq!(line, 6, "the later entry, the action's bind: {message}");
    assert!(message.contains("one key, one action"), "{message}");
    assert!(message.contains("keys.global.g"), "{message}");
    // The same key in two scopes is fine.
    parse(&format!(
        "{TWO}    bind: [{{key: g, scope: nav}}]\nkeys:\n  global:\n    g: lazygit\n"
    ))
    .expect("two scopes");
    let (_, _, message) = parse_err(&format!("{TWO}keys:\n  normal:\n    \"g g\": lazygit\n"));
    assert!(message.contains("one key"), "{message}");
}

#[test]
fn navigator_keys_and_the_prefix_need_an_override_or_are_refused() {
    let (line, column, message) =
        parse_err(&format!("{TWO}    bind: [{{key: C-k, scope: root}}]\n"));
    assert_eq!((line, column), (6, 12), "{message}");
    assert!(message.contains("decision 57"), "{message}");
    assert!(message.contains("override: true"), "{message}");
    parse(&format!(
        "{TWO}    bind: [{{key: C-k, scope: root, override: true}}]\n"
    ))
    .expect("an override takes it");
    // After prefix a x, C-k reaches no navigator.
    parse(&format!("{TWO}    bind: [C-k]\n")).expect("global");
    let (_, _, message) = parse_err(&format!(
        "{TWO}    bind: [{{key: C-b, scope: root, override: true}}]\n"
    ));
    assert!(message.contains("multiplexer prefix"), "{message}");
}

#[test]
fn none_is_not_an_action_name() {
    let (_, _, message) = parse_err("actions:\n  - name: none\n    run: x\n");
    assert!(message.contains("none unbinds"), "{message}");
}

#[test]
fn bind_entries_reject_unknown_fields_and_scopes() {
    assert!(parse(&format!("{TWO}    bind: [{{key: g, scope: dash}}]\n")).is_err());
    assert!(parse(&format!("{TWO}    bind: [{{key: g, where: nav}}]\n")).is_err());
    assert!(parse(&format!("{TWO}    menu: [dash]\n")).is_err());
}

#[test]
fn a_drop_in_names_its_own_file_for_a_bad_reference() {
    let dir = std::env::temp_dir().join(format!("tde-binds-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("config.d")).expect("dir");
    std::fs::write(dir.join("config.yaml"), TWO).expect("write");
    std::fs::write(
        dir.join("config.d/menus.yaml"),
        "menus:\n  portal:\n    - items: [nope]\n",
    )
    .expect("write");
    let err = Config::load_from(&dir.join("config.yaml")).expect_err("unknown");
    match err {
        ConfigError::Parse {
            path, line, column, ..
        } => {
            assert!(path.ends_with("config.d/menus.yaml"), "{}", path.display());
            assert_eq!((line, column), (3, 15));
        }
        other => panic!("{other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

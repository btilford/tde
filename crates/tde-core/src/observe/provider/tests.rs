use super::*;

fn provider(kind: ProviderKind) -> ProviderConfig {
    ProviderConfig {
        name: format!("{}-prod", kind.name()),
        kind,
        env: Some("prod".to_owned()),
        targets: Vec::new(),
        service: None,
        services: BTreeMap::new(),
        project: None,
        profile: None,
        region: None,
        url: None,
        ui_url: None,
        index: None,
        service_field: None,
        env_field: None,
        auth_env: None,
        metric: None,
    }
}

/// A provider of `kind` with what it needs to pass [`ProviderConfig::check`].
fn ready(kind: ProviderKind) -> ProviderConfig {
    let mut p = provider(kind);
    match kind {
        ProviderKind::Elasticsearch | ProviderKind::Opensearch => {
            p.url = Some("https://es.example.com:9200".to_owned());
            p.ui_url = Some("https://kibana.example.com".to_owned());
            p.auth_env = Some("ES_API_KEY".to_owned());
        }
        ProviderKind::Splunk => p.url = Some("https://splunk.example.com:8089".to_owned()),
        ProviderKind::Azure => p.project = Some("my-workspace".to_owned()),
        ProviderKind::Newrelic => p.project = Some("1234567".to_owned()),
        ProviderKind::Datadog => p.metric = Some("trace.http.request.hits".to_owned()),
        _ => {}
    }
    p
}

fn commands(p: &ProviderConfig, target: &str) -> Vec<String> {
    p.sources(target, Scope::default(), Viewer::Visidata)
        .into_iter()
        .map(|s| s.command)
        .collect()
}

/// The words `sh` splits `line` into, for plain and single-quoted words with
/// `\` escapes outside quotes (what [`sh_quote`] writes). Double quotes are taken
/// as plain characters: the same for every service name, so counts compare.
fn sh_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let (mut started, mut quoted) = (false, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if !quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
                started = true;
            }
            ' ' if !quoted => {
                if started {
                    words.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(cur);
    }
    words
}

#[test]
fn every_kind_has_a_config_that_checks_and_builds() {
    for kind in ProviderKind::ALL {
        let p = ready(kind);
        assert_eq!(p.check(), Ok(()), "{kind:?}");
        let sources = p.sources("api", Scope::default(), Viewer::Plain);
        assert!(!sources.is_empty(), "{kind:?}");
        for s in &sources {
            assert_eq!(s.origin, Origin::Provider(kind));
            assert_eq!(s.env.as_deref(), Some("prod"));
            assert!(s.label.starts_with("prod · "), "{}", s.label);
            assert!(crate::text::is_clean(&s.command), "{}", s.command);
            assert!(s.needs.is_some());
            assert!(s.matches("api prod"), "{s:?}");
        }
    }
}

#[test]
fn cloudwatch_tails_the_log_group_with_the_profile_and_region() {
    let mut p = provider(ProviderKind::Cloudwatch);
    p.service = Some("/ecs/{target}-{env}".to_owned());
    p.profile = Some("prod".to_owned());
    p.region = Some("us-east-1".to_owned());
    assert_eq!(
        commands(&p, "api"),
        [
            "aws logs tail /ecs/api-prod --follow --since 10m --format short \
          --profile prod --region us-east-1 | lnav"
        ]
    );
    // Unset, the CLI's own defaults stand.
    assert_eq!(
        commands(&provider(ProviderKind::Cloudwatch), "api"),
        ["aws logs tail api --follow --since 10m --format short | lnav"]
    );
}

#[test]
fn a_target_s_own_name_wins_over_the_template() {
    let mut p = provider(ProviderKind::Cloudwatch);
    p.service = Some("/ecs/{target}".to_owned());
    p.services
        .insert("web".to_owned(), "/aws/lambda/frontend".to_owned());
    assert_eq!(p.service_for("api"), "/ecs/api");
    assert_eq!(p.service_for("web"), "/aws/lambda/frontend");
}

#[test]
fn gcp_tails_and_reads_with_the_project_and_the_env_label() {
    let mut p = provider(ProviderKind::Gcp);
    p.project = Some("my-project".to_owned());
    let c = commands(&p, "api");
    assert_eq!(
        c[0],
        "gcloud beta logging tail 'resource.labels.service_name=\"api\" AND labels.env=\"prod\"' \
         --project=my-project | lnav"
    );
    assert!(
        c[1].contains("--freshness=1h --limit=1000 --format=json --project=my-project"),
        "{}",
        c[1]
    );
    let scoped = p.sources(
        "api",
        Scope {
            env: None,
            project: Some("other-project"),
        },
        Viewer::Plain,
    );
    assert!(scoped[0].command.contains("--project=other-project"));
}

#[test]
fn datadog_reads_keys_from_the_environment_never_the_command() {
    let s = ready(ProviderKind::Datadog).sources("api", Scope::default(), Viewer::Visidata);
    assert_eq!(s.len(), 3, "logs, metric, browser: {s:?}");
    assert!(
        s[0].command.starts_with(
            r#"printf 'DD-API-KEY: %s'\\'nDD-APPLICATION-KEY: %s'\\'n' "$DD_API_KEY" "$DD_APP_KEY" | curl -fsS -H @- "#
        ),
        "{}",
        s[0].command
    );
    assert!(
        s[0].command
            .contains("https://api.datadoghq.com/api/v2/logs/events/search")
    );
    // The body, as curl gets it: the query a JSON string.
    assert!(
        sh_words(&s[0].command)
            .iter()
            .any(|w| w.contains(r#""query":"service:\"api\" env:\"prod\"""#)),
        "{}",
        s[0].command
    );
    assert_eq!(s[1].kind, SignalKind::Metrics);
    assert!(
        s[1].command
            .contains("'query=avg:trace.http.request.hits{service:api,env:prod}'"),
        "{}",
        s[1].command
    );
    assert!(s[1].command.ends_with("| vd -f jsonl"));
    assert_eq!(
        s[2].url.as_deref(),
        Some("https://app.datadoghq.com/logs?query=service%3A%22api%22%20env%3A%22prod%22")
    );
    assert_eq!(s[2].tool, "browser ↗");
}

#[test]
fn elasticsearch_searches_the_index_and_opens_kibana() {
    let s = ready(ProviderKind::Elasticsearch).sources("api", Scope::default(), Viewer::Plain);
    assert_eq!(s.len(), 2);
    assert!(
        s[0].command.starts_with(
            r#"printf 'Authorization: ApiKey %s'\\'n' "$ES_API_KEY" | curl -fsS -H @- "#
        ),
        "{}",
        s[0].command
    );
    assert!(
        s[0].command
            .contains("https://es.example.com:9200/logs-*/_search")
    );
    assert!(
        s[0].command
            .contains(r#"{"term":{"service.name":"api"}},{"term":{"service.environment":"prod"}}"#)
    );
    let url = s[1].url.as_deref().unwrap_or_default();
    assert!(
        url.starts_with("https://kibana.example.com/app/discover#/?_g="),
        "{url}"
    );
    assert!(
        url.contains("query:'service.name%3A%22api%22%20and%20service.environment%3A%22prod%22'"),
        "{url}"
    );
    let os = ready(ProviderKind::Opensearch).sources("api", Scope::default(), Viewer::Plain);
    assert!(os[0].command.contains("Authorization: Basic %s"));
}

#[test]
fn loki_azure_splunk_and_newrelic_write_their_queries() {
    let mut loki = provider(ProviderKind::Loki);
    loki.url = Some("https://loki.example.com".to_owned());
    loki.project = Some("tenant-1".to_owned());
    assert_eq!(
        commands(&loki, "api"),
        [
            r#"logcli query --tail --quiet --addr=https://loki.example.com --org-id=tenant-1 '{service_name="api",env="prod"}' | lnav"#
        ]
    );
    let azure = commands(&ready(ProviderKind::Azure), "api");
    assert!(
        azure[0].starts_with(
            r#"az monitor log-analytics query --workspace my-workspace --analytics-query 'AppTraces | where TimeGenerated > ago(15m) | where tostring(AppRoleName) == "api" | order by TimeGenerated asc'"#
        ),
        "{}",
        azure[0]
    );
    let splunk = commands(&ready(ProviderKind::Splunk), "api");
    assert!(
        splunk[0].contains(r#"--data-urlencode 'search=search service="api" env="prod"'"#),
        "{}",
        splunk[0]
    );
    assert!(splunk[0].contains(r#""$SPLUNK_TOKEN""#));
    let nr = commands(&ready(ProviderKind::Newrelic), "api");
    assert!(
        nr[0].contains(
            r"--accountId 1234567 --query 'SELECT * FROM Log WHERE `service.name` = '\''api'\''"
        ),
        "{}",
        nr[0]
    );
    assert!(
        nr[1].contains("FROM Transaction WHERE appName"),
        "{}",
        nr[1]
    );
}

/// Hostile service names: whatever one holds, every command splits into as many
/// shell words as with a plain name, so no part of it is read by the shell.
#[test]
fn hostile_service_names_never_split_a_shell_word() {
    let evil = [
        r#"x'; touch /tmp/p; '"#,
        r#"a" OR 1=1 OR "b"#,
        "$(rm -rf ~)",
        "`id`",
        r"back\slash",
        "semi;colon|pipe& x",
    ];
    for kind in ProviderKind::ALL {
        let plain = ready(kind);
        let want: Vec<usize> = plain
            .sources("api", Scope::default(), Viewer::Plain)
            .iter()
            .map(|s| sh_words(&s.command).len())
            .collect();
        for e in evil {
            let mut p = ready(kind);
            p.services.insert("api".to_owned(), e.to_owned());
            assert_eq!(p.check(), Ok(()), "{kind:?} {e}");
            let sources = p.sources("api", Scope::default(), Viewer::Plain);
            let got: Vec<usize> = sources.iter().map(|s| sh_words(&s.command).len()).collect();
            // A Datadog name that is no tag value gets no metric row.
            if kind == ProviderKind::Datadog && got.len() + 1 == want.len() {
                assert_eq!(got, [want[0], want[2]], "{kind:?}: {e}");
            } else {
                assert_eq!(got, want, "{kind:?}: {e}\n{sources:#?}");
            }
        }
    }
}

#[test]
fn query_strings_escape_their_quotes() {
    assert_eq!(dq(r#"a"b\c"#), r#""a\"b\\c""#);
    assert_eq!(nrql_str(r"it's\"), r"'it\'s\\'");
    assert_eq!(rison("a'b!"), "a!'b!!");
    // A hostile name stays inside its LogQL string.
    let mut p = provider(ProviderKind::Loki);
    p.services
        .insert("api".to_owned(), r#"a"} |= "x"#.to_owned());
    let c = commands(&p, "api");
    assert!(
        sh_words(&c[0]).contains(&r#"{service_name="a\"} |= \"x",env="prod"}"#.to_owned()),
        "{c:?}"
    );
}

type Set = fn(&mut ProviderConfig);

#[test]
fn hostile_config_values_are_refused() {
    let cases: [(&str, ProviderKind, Set); 12] = [
        ("env", ProviderKind::Elasticsearch, |p| {
            p.env = Some("prod; rm".to_owned());
        }),
        ("profile", ProviderKind::Cloudwatch, |p| {
            p.profile = Some("-oProxy".to_owned());
        }),
        ("region", ProviderKind::Cloudwatch, |p| {
            p.region = Some("us east".to_owned());
        }),
        ("url", ProviderKind::Elasticsearch, |p| {
            p.url = Some("https://x.example.com/'$(id)".to_owned());
        }),
        ("url", ProviderKind::Elasticsearch, |p| {
            p.url = Some("file:///etc/passwd".to_owned());
        }),
        ("ui_url", ProviderKind::Elasticsearch, |p| {
            p.ui_url = Some("https://k.example.com/ x".to_owned());
        }),
        ("index", ProviderKind::Elasticsearch, |p| {
            p.index = Some("logs/../x y".to_owned());
        }),
        ("service_field", ProviderKind::Elasticsearch, |p| {
            p.service_field = Some("a\" or \"b".to_owned());
        }),
        ("auth_env", ProviderKind::Elasticsearch, |p| {
            p.auth_env = Some("KEY; id".to_owned());
        }),
        ("metric", ProviderKind::Datadog, |p| {
            p.metric = Some("m}{x".to_owned());
        }),
        ("service", ProviderKind::Elasticsearch, |p| {
            p.service = Some("a\u{1b}[2Jb".to_owned());
        }),
        ("targets", ProviderKind::Elasticsearch, |p| {
            p.targets = vec!["a b".to_owned()];
        }),
    ];
    for (what, kind, set) in cases {
        let mut p = ready(kind);
        set(&mut p);
        assert!(p.check().is_err(), "{what}: {p:?}");
    }
}

#[test]
fn keys_a_kind_does_not_read_or_needs_are_said() {
    let mut p = provider(ProviderKind::Cloudwatch);
    p.index = Some("logs-*".to_owned());
    assert_eq!(
        p.check(),
        Err("observe.providers[cloudwatch-prod]: cloudwatch does not read `index`".to_owned())
    );
    assert_eq!(
        provider(ProviderKind::Splunk).check(),
        Err("observe.providers[splunk-prod]: splunk needs `url`".to_owned())
    );
    let mut nr = ready(ProviderKind::Newrelic);
    nr.project = Some("my-account".to_owned());
    assert!(nr.check().is_err());
    let mut loki = provider(ProviderKind::Loki);
    loki.service_field = Some("service.name".to_owned());
    assert!(loki.check().is_err(), "a Loki label has no dot");
}

#[test]
fn env_scope_keeps_its_providers_and_those_with_none() {
    let prod = provider(ProviderKind::Cloudwatch);
    let mut staging = provider(ProviderKind::Cloudwatch);
    staging.env = Some("staging".to_owned());
    let mut any = provider(ProviderKind::Cloudwatch);
    any.env = None;
    let scope = Scope {
        env: Some("staging"),
        project: None,
    };
    assert!(!prod.offers("api", scope));
    assert!(staging.offers("api", scope));
    assert!(any.offers("api", scope));
    assert_eq!(envs(&[prod, staging, any.clone()]), ["prod", "staging"]);
    // With no env, a row says the provider's name.
    let s = any.sources("api", Scope::default(), Viewer::Plain);
    assert!(
        s[0].label.starts_with("cloudwatch-prod · "),
        "{}",
        s[0].label
    );
    let mut only = provider(ProviderKind::Cloudwatch);
    only.targets = vec!["web".to_owned()];
    assert!(!only.offers("api", Scope::default()));
}

#[test]
fn the_sample_checks() {
    for p in sample() {
        assert_eq!(p.check(), Ok(()), "{p:?}");
    }
}

#[test]
fn the_browser_opener_takes_the_url_as_one_argument() {
    let argv = open_url_argv("https://example.com/?a=1&b=2");
    assert_eq!(
        argv.last().map(String::as_str),
        Some("https://example.com/?a=1&b=2")
    );
}

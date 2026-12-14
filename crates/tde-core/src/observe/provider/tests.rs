use super::*;

fn provider(kind: ProviderKind) -> ProviderConfig {
    ProviderConfig {
        env: Some("prod".to_owned()),
        ..ProviderConfig::new(&format!("{}-prod", kind.name()), kind)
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
        ProviderKind::Azure => p.workspace = Some("my-workspace".to_owned()),
        ProviderKind::Newrelic => p.account = Some("1234567".to_owned()),
        ProviderKind::Datadog => p.metric = Some("trace.http.request.hits".to_owned()),
        ProviderKind::Dash0 => {
            p.region = Some("eu-west-1".to_owned());
            p.metric = Some("http_server_request_duration_seconds_count".to_owned());
        }
        _ => {}
    }
    p
}

fn commands(p: &ProviderConfig, target: &str) -> Vec<String> {
    p.sources(target, None, Viewer::Visidata)
        .expect("sources")
        .into_iter()
        .map(|s| s.command)
        .collect()
}

/// The URLs of its browser rows.
fn urls(p: &ProviderConfig, target: &str) -> Vec<String> {
    p.sources(target, None, Viewer::Visidata)
        .expect("sources")
        .into_iter()
        .filter_map(|s| s.url)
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
        let sources = p.sources("api", None, Viewer::Plain).expect("sources");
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
        commands(&p, "api")[0],
        "aws logs tail --follow --since 10m --format short \
         --profile prod --region us-east-1 -- /ecs/api-prod | lnav"
    );
    assert_eq!(
        urls(&p, "api"),
        [
            "https://us-east-1.console.aws.amazon.com/cloudwatch/home?region=us-east-1#logsV2:log-groups/log-group/$252Fecs$252Fapi-prod"
        ]
    );
    // Unset, the CLI's own defaults stand.
    let plain = provider(ProviderKind::Cloudwatch);
    assert_eq!(
        commands(&plain, "api")[0],
        "aws logs tail --follow --since 10m --format short -- api | lnav"
    );
    assert_eq!(
        urls(&plain, "api"),
        ["https://console.aws.amazon.com/cloudwatch/home#logsV2:log-groups/log-group/api"]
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
    let scoped = p
        .sources("api", Some("other-project"), Viewer::Plain)
        .expect("sources");
    assert!(scoped[0].command.contains("--project=other-project"));
    assert_eq!(
        scoped[2].url.as_deref(),
        Some(
            "https://console.cloud.google.com/logs/query;query=resource.labels.service_name%3D%22api%22%20AND%20labels.env%3D%22prod%22?project=other-project"
        )
    );
}

#[test]
fn datadog_reads_keys_from_the_environment_never_the_command() {
    let s = ready(ProviderKind::Datadog)
        .sources("api", None, Viewer::Visidata)
        .expect("sources");
    assert_eq!(s.len(), 3, "logs, metric, browser: {s:?}");
    assert!(
        s[0].command.starts_with(
            r#"printf 'DD-API-KEY: %s'\\'nDD-APPLICATION-KEY: %s'\\'n' "$DD_API_KEY" "$DD_APP_KEY" | curl -fsS --globoff -H @- "#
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
    let s = ready(ProviderKind::Elasticsearch)
        .sources("api", None, Viewer::Plain)
        .expect("sources");
    assert_eq!(s.len(), 2);
    assert!(
        s[0].command.starts_with(
            r#"printf 'Authorization: ApiKey %s'\\'n' "$ES_API_KEY" | curl -fsS --globoff -H @- "#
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
    let os = ready(ProviderKind::Opensearch)
        .sources("api", None, Viewer::Plain)
        .expect("sources");
    assert!(os[0].command.contains("Authorization: Basic %s"));
}

#[test]
fn loki_azure_splunk_and_newrelic_write_their_queries() {
    let mut loki = provider(ProviderKind::Loki);
    loki.url = Some("https://loki.example.com".to_owned());
    loki.tenant = Some("tenant-1".to_owned());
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
            .sources("api", None, Viewer::Plain)
            .expect("sources")
            .iter()
            .map(|s| sh_words(&s.command).len())
            .collect();
        for e in evil {
            let mut p = ready(kind);
            p.services.insert("api".to_owned(), e.to_owned());
            assert_eq!(p.check(), Ok(()), "{kind:?} {e}");
            let sources = p.sources("api", None, Viewer::Plain).expect("sources");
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
    assert_eq!(dquote(r#"a"b\c"#), r#""a\"b\\c""#);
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
    let cases: [(&str, ProviderKind, Set); 19] = [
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
        ("dataset", ProviderKind::Dash0, |p| {
            p.dataset = Some("prod'; id".to_owned());
        }),
        ("dataset", ProviderKind::Dash0, |p| {
            p.dataset = Some("--api-url=x".to_owned());
        }),
        ("region", ProviderKind::Dash0, |p| {
            p.region = Some("evil.example.com".to_owned());
        }),
        ("metric", ProviderKind::Dash0, |p| {
            p.metric = Some("up}[5m])) or vector(1".to_owned());
        }),
        ("metric", ProviderKind::Dash0, |p| {
            p.metric = Some("trace.http.request.hits".to_owned());
        }),
        ("auth_env", ProviderKind::Dash0, |p| {
            p.auth_env = Some("$(id)".to_owned());
        }),
        ("url", ProviderKind::Dash0, |p| {
            p.region = None;
            p.url = Some("http://dash0.example.com".to_owned());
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
    nr.account = Some("my-account".to_owned());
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
    // Every env's are offered: the picker and --print keep one.
    assert!(prod.offers("api"));
    assert!(staging.offers("api"));
    assert_eq!(envs(&[prod, staging, any.clone()]), ["prod", "staging"]);
    // With no env, a row says the provider's name.
    let s = any.sources("api", None, Viewer::Plain).expect("sources");
    assert!(
        s[0].label.starts_with("cloudwatch-prod · "),
        "{}",
        s[0].label
    );
    let mut only = provider(ProviderKind::Cloudwatch);
    only.targets = vec!["web".to_owned()];
    assert!(!only.offers("api"));
}

#[test]
fn the_sample_checks() {
    for p in sample() {
        assert_eq!(p.check(), Ok(()), "{p:?}");
    }
}

#[test]
fn the_browser_opener_takes_an_http_url_as_one_argument_and_nothing_else() {
    let argv = open_url_argv("https://example.com/?a=1&b=2").expect("http(s)");
    assert_eq!(
        argv.last().map(String::as_str),
        Some("https://example.com/?a=1&b=2")
    );
    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "-a https://example.com",
        "/usr/bin/id",
        "https://example.com/ x",
        "https://example.com/\u{1b}[2J",
    ] {
        assert!(open_url_argv(bad).is_err(), "{bad}");
    }
    // A row on such a URL is greyed, says why, and has no URL to open.
    let s = browser_row(
        Origin::Netdata,
        SignalKind::Metrics,
        "x".to_owned(),
        "api",
        "file:///etc/passwd".to_owned(),
    );
    assert_eq!(s.url, None);
    assert!(s.missing.is_some_and(|m| m.contains("not an http(s) URL")));
}

#[test]
fn urls_with_user_info_are_refused_and_keys_need_https() {
    let mut es = ready(ProviderKind::Elasticsearch);
    es.url = Some("https://user:pw@es.example.com:9200".to_owned());
    assert!(es.check().is_err(), "user info in url");
    let mut es = ready(ProviderKind::Elasticsearch);
    es.ui_url = Some("https://kibana.example.com@203.0.113.9".to_owned());
    assert!(es.check().is_err(), "user info in ui_url");
    // An @ in the path is not user info.
    let mut es = ready(ProviderKind::Elasticsearch);
    es.url = Some("https://es.example.com/@proxy".to_owned());
    assert_eq!(es.check(), Ok(()));
    // auth_env sends a key: https, or http to this machine only.
    let mut es = ready(ProviderKind::Elasticsearch);
    es.url = Some("http://es.example.com:9200".to_owned());
    assert!(
        es.check().is_err_and(|e| e.contains("use https")),
        "{:?}",
        es.check()
    );
    for local in [
        "http://localhost:9200",
        "http://127.0.0.1:9200",
        "http://[::1]:9200",
    ] {
        es.url = Some(local.to_owned());
        assert_eq!(es.check(), Ok(()), "{local}");
    }
    es.url = Some("http://localhost.example.com:9200".to_owned());
    assert!(es.check().is_err(), "not the loopback");
    // Without a key, plain http is the user's choice.
    es.url = Some("http://es.example.com:9200".to_owned());
    es.auth_env = None;
    assert_eq!(es.check(), Ok(()));
    // Splunk always sends its token.
    let mut splunk = ready(ProviderKind::Splunk);
    splunk.url = Some("http://splunk.example.com:8089".to_owned());
    assert!(splunk.check().is_err());
}

#[test]
fn a_service_never_starts_with_a_dash_and_env_needs_an_env() {
    let mut p = provider(ProviderKind::Cloudwatch);
    p.service = Some("--profile=evil".to_owned());
    assert!(p.check().is_err());
    let mut p = provider(ProviderKind::Cloudwatch);
    p.services.insert("api".to_owned(), "-x".to_owned());
    assert!(p.check().is_err());
    let mut p = provider(ProviderKind::Cloudwatch);
    p.env = None;
    p.service = Some("/ecs/{target}-{env}".to_owned());
    assert_eq!(
        p.check(),
        Err(
            "observe.providers[cloudwatch-prod]: service \"/ecs/{target}-{env}\" has {env}, \
             and the provider names no env"
                .to_owned()
        )
    );
}

#[test]
fn every_curl_call_turns_globbing_off() {
    let mut seen = 0;
    for kind in ProviderKind::ALL {
        for c in commands(&ready(kind), "api") {
            for (i, _) in c.match_indices("curl ") {
                seen += 1;
                assert!(c[i..].starts_with("curl -fsS --globoff "), "{c}");
            }
        }
    }
    assert!(
        seen >= 4,
        "datadog logs and metric, elasticsearch, opensearch, splunk"
    );
}

#[test]
fn azure_brackets_fields_that_are_no_identifier() {
    assert_eq!(kql_field("AppRoleName"), "AppRoleName");
    assert_eq!(kql_field("service-name"), "['service-name']");
    assert_eq!(kql_field("@env"), "['@env']");
    assert_eq!(
        kql_field("Properties.service-name"),
        "Properties['service-name']"
    );
    assert_eq!(kql_field("Properties.env"), "Properties.env");
    let mut p = ready(ProviderKind::Azure);
    p.service_field = Some("Properties.service-name".to_owned());
    p.env_field = Some("@env".to_owned());
    assert_eq!(p.check(), Ok(()));
    let c = commands(&p, "api");
    assert!(
        sh_words(&c[0]).iter().any(|w| w
            == r#"AppTraces | where TimeGenerated > ago(15m) | where tostring(Properties['service-name']) == "api" | where tostring(['@env']) == "prod" | order by TimeGenerated asc"#),
        "{}",
        c[0]
    );
}

#[test]
fn discover_opens_on_the_data_view_in_kibana_and_dashboards() {
    let mut es = ready(ProviderKind::Elasticsearch);
    es.data_view = Some("logs-view".to_owned());
    let url = urls(&es, "api").remove(0);
    assert!(
        url.starts_with(
            "https://kibana.example.com/app/discover#/?_g=(time:(from:now-15m,to:now))&_a=(index:'logs-view',query:(language:kuery,query:'"
        ),
        "{url}"
    );
    // OpenSearch Dashboards 2.11 and later: the data explorer's Discover.
    let os = ready(ProviderKind::Opensearch);
    let url = urls(&os, "api").remove(0);
    assert_eq!(
        url,
        "https://kibana.example.com/app/data-explorer/discover#?_a=(discover:(columns:!(_source),isDirty:!f,sort:!()),metadata:(view:discover))\
         &_g=(filters:!(),refreshInterval:(pause:!t,value:0),time:(from:now-15m,to:now))\
         &_q=(filters:!(),query:(language:kuery,query:'service.name%3A%22api%22%20and%20service.environment%3A%22prod%22'))"
    );
    let mut os = ready(ProviderKind::Opensearch);
    os.data_view = Some("d1d3-0042".to_owned());
    assert!(urls(&os, "api")[0].contains("metadata:(indexPattern:'d1d3-0042',view:discover)"));
    let mut bad = ready(ProviderKind::Opensearch);
    bad.data_view = Some("x'y".to_owned());
    assert!(bad.check().is_err());
}

#[test]
fn datadog_s_site_names_its_api_and_its_app() {
    for (site, api, app) in [
        (
            None,
            "https://api.datadoghq.com",
            "https://app.datadoghq.com",
        ),
        (
            Some("us3.datadoghq.com"),
            "https://api.us3.datadoghq.com",
            "https://us3.datadoghq.com",
        ),
        (
            Some("us5.datadoghq.com"),
            "https://api.us5.datadoghq.com",
            "https://us5.datadoghq.com",
        ),
        (
            Some("datadoghq.eu"),
            "https://api.datadoghq.eu",
            "https://app.datadoghq.eu",
        ),
        (
            Some("ap1.datadoghq.com"),
            "https://api.ap1.datadoghq.com",
            "https://ap1.datadoghq.com",
        ),
        (
            Some("ap2.datadoghq.com"),
            "https://api.ap2.datadoghq.com",
            "https://ap2.datadoghq.com",
        ),
        (
            Some("ddog-gov.com"),
            "https://api.ddog-gov.com",
            "https://app.ddog-gov.com",
        ),
    ] {
        let mut p = ready(ProviderKind::Datadog);
        p.site = site.map(str::to_owned);
        assert_eq!(p.check(), Ok(()), "{site:?}");
        let s = p.sources("api", None, Viewer::Plain).expect("sources");
        assert!(
            s[0].command
                .contains(&format!("{api}/api/v2/logs/events/search")),
            "{site:?}: {}",
            s[0].command
        );
        assert!(
            s[1].command.contains(&format!("{api}/api/v1/query")),
            "{site:?}"
        );
        assert!(
            s[2].url
                .as_deref()
                .is_some_and(|u| u.starts_with(&format!("{app}/logs?query="))),
            "{site:?}: {:?}",
            s[2].url
        );
    }
    let mut p = ready(ProviderKind::Datadog);
    p.site = Some("evil.example.com".to_owned());
    assert!(
        p.check()
            .is_err_and(|e| e.contains("is not a Datadog site"))
    );
    let mut p = ready(ProviderKind::Datadog);
    p.url = Some("https://api.datadoghq.com".to_owned());
    assert!(p.check().is_err(), "datadog reads site, not url");
}

#[test]
fn loki_opens_grafana_explore_with_the_query() {
    let mut loki = provider(ProviderKind::Loki);
    loki.ui_url = Some("https://grafana.example.com/".to_owned());
    loki.datasource = Some("loki-uid".to_owned());
    let url = urls(&loki, "api").remove(0);
    let panes = url
        .strip_prefix("https://grafana.example.com/explore?schemaVersion=1&panes=")
        .expect("the Explore URL");
    let json = percent_decode(panes);
    let v: serde_json::Value = serde_json::from_str(&json).expect("JSON");
    assert_eq!(v["a"]["datasource"], "loki-uid");
    assert_eq!(
        v["a"]["queries"][0]["expr"],
        r#"{service_name="api",env="prod"}"#
    );
    assert_eq!(v["a"]["queries"][0]["datasource"]["type"], "loki");
    assert_eq!(v["a"]["range"]["from"], "now-15m");
    assert!(!panes.contains(['{', '"', ' ']), "{panes}");
}

#[test]
fn a_dashboard_url_is_a_browser_row_of_any_kind() {
    for kind in ProviderKind::ALL {
        let mut p = ready(kind);
        p.dashboard_url = Some(
            "https://console.aws.amazon.com/cloudwatch/home?region=us-east-1#dashboards/dashboard/api-prod"
                .to_owned(),
        );
        assert_eq!(p.check(), Ok(()), "{kind:?}");
        let s = p.sources("api", None, Viewer::Plain).expect("sources");
        let last = s.last().expect("a row");
        assert_eq!(last.label, "prod · dashboard");
        assert_eq!(last.tool, "browser ↗");
        assert_eq!(last.kind, SignalKind::Metrics);
        assert_eq!(last.url, p.dashboard_url);
    }
    let mut p = ready(ProviderKind::Gcp);
    p.dashboard_url = Some("https://grafana.example.com/d/x?var='a'".to_owned());
    assert!(p.check().is_err(), "a quote");
}

/// `%XX` decoded, for reading a URL back in a test.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).expect("hex");
            out.push(u8::from_str_radix(hex, 16).expect("hex"));
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("utf-8")
}

#[test]
fn dash0_queries_logs_with_its_cli_and_never_writes_the_token() {
    let mut p = ready(ProviderKind::Dash0);
    p.dataset = Some("prod-data".to_owned());
    let s = p.sources("api", None, Viewer::Visidata).expect("sources");
    assert_eq!(s.len(), 3, "logs, metric, browser: {s:?}");
    // The CLI reads DASH0_AUTH_TOKEN (or its profile) itself: nothing before it.
    assert!(
        s[0].command.starts_with(
            "dash0 logs query --api-url https://api.eu-west-1.aws.dash0.com --dataset prod-data --filter "
        ),
        "{}",
        s[0].command
    );
    assert!(
        s[0].command.ends_with(&format!(
            "--from now-15m --to now --limit 1000 -o json | jq -r {} | lnav",
            sh_quote(DASH0_LOG_LINES)
        )),
        "{}",
        s[0].command
    );
    assert_eq!(s[0].needs.as_deref(), Some("dash0"));
    // The filter, as the CLI gets it: one JSON word.
    let words = sh_words(&s[0].command);
    let at = words
        .iter()
        .position(|w| w == "--filter")
        .expect("--filter");
    let f: serde_json::Value = serde_json::from_str(&words[at + 1]).expect("JSON");
    assert_eq!(
        f,
        serde_json::json!([
            {"key": "service.name", "operator": "is", "value": "api"},
            {"key": "deployment.environment.name", "operator": "is", "value": "prod"},
        ])
    );
    // The metric: curl with the token on its standard input, and only when
    // there is one (a `dash0 login` profile's is not curl's).
    assert_eq!(s[1].kind, SignalKind::Metrics);
    assert_eq!(s[1].needs.as_deref(), Some("curl"));
    assert!(
        s[1].command.starts_with(
            r#"if [ -z "$DASH0_AUTH_TOKEN" ]; then echo 'dash0 metric: set DASH0_AUTH_TOKEN to a static auth token; a dash0 login profile is not enough' >&2; exit 1; fi; now=$(date +%s); printf 'Authorization: Bearer %s'\\'n' "$DASH0_AUTH_TOKEN" | curl -fsS --globoff -G -H @- "#
        ),
        "{}",
        s[1].command
    );
    assert!(
        s[1].command.contains(
            r#"'query=sum(rate(http_server_request_duration_seconds_count{service_name="api",deployment_environment_name="prod"}[5m]))'"#
        ),
        "{}",
        s[1].command
    );
    assert!(
        s[1].command.contains(
            "--data-urlencode step=60 --data-urlencode dataset=prod-data \
             https://api.eu-west-1.aws.dash0.com/api/prometheus/api/v1/query_range \
             --data-urlencode \"start=$((now - 3600))\" --data-urlencode \"end=$now\" | "
        ),
        "{}",
        s[1].command
    );
    assert!(s[1].command.ends_with("| vd -f jsonl"));
    // The web app's logs explorer, as the Dash0 CLI links it.
    let url = s[2].url.as_deref().unwrap_or_default();
    let query = url
        .strip_prefix("https://app.dash0.com/goto/logs?dataset=prod-data&filter=")
        .expect("the logs explorer");
    let (filter, rest) = query.split_once('&').expect("from and to");
    assert_eq!(rest, "from=now-15m&to=now");
    let f2: serde_json::Value = serde_json::from_str(&percent_decode(filter)).expect("JSON");
    assert_eq!(f2, f);
    assert_eq!(s[2].tool, "browser ↗");
    for c in s.iter().map(|s| &s.command) {
        assert!(!c.contains("--auth-token"), "{c}");
    }
}

#[test]
fn dash0_hands_another_token_variable_over_in_the_environment() {
    let mut p = ready(ProviderKind::Dash0);
    p.auth_env = Some("DASH0_PROD_TOKEN".to_owned());
    let c = commands(&p, "api");
    // Only when it is set: an empty one would mask the CLI profile's token.
    assert!(
        c[0].starts_with(
            r#"(if [ -n "$DASH0_PROD_TOKEN" ]; then export DASH0_AUTH_TOKEN="$DASH0_PROD_TOKEN"; fi; dash0 logs query "#
        ),
        "{}",
        c[0]
    );
    assert!(c[0].contains(" -o json) | jq -r "), "{}", c[0]);
    assert!(
        c[1].starts_with(
            r#"if [ -z "$DASH0_PROD_TOKEN" ]; then echo 'dash0 metric: set DASH0_PROD_TOKEN "#
        ),
        "{}",
        c[1]
    );
    assert!(
        c[1].contains(r#"printf 'Authorization: Bearer %s'\\'n' "$DASH0_PROD_TOKEN" | curl "#),
        "{}",
        c[1]
    );
    // The value is never in curl's or the CLI's arguments.
    for c in &c {
        for w in sh_words(c) {
            assert!(!w.contains("Bearer ") || w.ends_with("%s\\n"), "{w}");
        }
    }
}

#[test]
fn dash0_s_region_names_its_api_and_the_app_is_one() {
    for (region, api) in [
        ("eu-west-1", "https://api.eu-west-1.aws.dash0.com"),
        ("eu-central-1", "https://api.eu-central-1.aws.dash0.com"),
        ("us-east-1", "https://api.us-east-1.aws.dash0.com"),
        ("us-west-2", "https://api.us-west-2.aws.dash0.com"),
        ("europe-west4", "https://api.europe-west4.gcp.dash0.com"),
    ] {
        assert_eq!(dash0_api_url(region).as_deref(), Some(api));
        let mut p = ready(ProviderKind::Dash0);
        p.region = Some(region.to_owned());
        assert_eq!(p.check(), Ok(()), "{region}");
        let s = p.sources("api", None, Viewer::Plain).expect("sources");
        assert!(
            s[0].command.contains(&format!("--api-url {api} ")),
            "{region}: {}",
            s[0].command
        );
        assert!(
            s[1].command
                .contains(&format!("{api}/api/prometheus/api/v1/query_range")),
            "{region}"
        );
        assert!(
            s[2].url
                .as_deref()
                .is_some_and(|u| u.starts_with("https://app.dash0.com/goto/logs?filter=")),
            "{region}: {:?}",
            s[2].url
        );
    }
    let mut p = ready(ProviderKind::Dash0);
    p.region = Some("ap-south-1".to_owned());
    assert!(
        p.check()
            .is_err_and(|e| e.contains("is not a Dash0 region"))
    );
    let mut p = ready(ProviderKind::Dash0);
    p.url = Some("https://api.eu-west-1.aws.dash0.com".to_owned());
    assert!(p.check().is_err_and(|e| e.contains("not both")));
    // A URL of its own: its app is `app.` and the host's last two labels.
    p.region = None;
    p.url = Some("https://api.dash0-dev.example.com:8443/".to_owned());
    assert_eq!(p.check(), Ok(()));
    let s = p.sources("api", None, Viewer::Plain).expect("sources");
    assert!(
        s[0].command
            .contains("--api-url https://api.dash0-dev.example.com:8443 ")
    );
    assert!(
        s[2].url
            .as_deref()
            .is_some_and(|u| u.starts_with("https://app.example.com/goto/logs?"))
    );
    // On the loopback, http is allowed and no app can be named.
    p.url = Some("http://127.0.0.1:8080".to_owned());
    assert_eq!(p.check(), Ok(()));
    let s = p.sources("api", None, Viewer::Plain).expect("sources");
    assert_eq!(s.len(), 2, "logs and metric, no browser: {s:?}");
    assert_eq!(dash0_app_url("http://localhost:8080"), None);
    assert_eq!(dash0_app_url("http://[::1]:8080"), None);
    assert_eq!(
        dash0_app_url("https://API.Dash0.com."),
        Some("https://app.dash0.com".to_owned())
    );
}

#[test]
fn dash0_without_an_api_leaves_it_to_the_cli_and_has_no_metric() {
    let p = provider(ProviderKind::Dash0);
    let s = p.sources("api", None, Viewer::Plain).expect("sources");
    assert_eq!(s.len(), 2, "{s:?}");
    assert!(
        s[0].command.starts_with("dash0 logs query --filter "),
        "{}",
        s[0].command
    );
    assert!(
        s[1].url
            .as_deref()
            .is_some_and(|u| u.starts_with("https://app.dash0.com/goto/logs?filter="))
    );
    let mut m = provider(ProviderKind::Dash0);
    m.metric = Some("up".to_owned());
    assert!(
        m.check()
            .is_err_and(|e| e.contains("needs `region` or `url`"))
    );
    // https is needed: the token goes with every call.
    let mut h = provider(ProviderKind::Dash0);
    h.url = Some("http://api.eu-west-1.aws.dash0.com".to_owned());
    assert!(h.check().is_err_and(|e| e.contains("use https")));
}

#[test]
fn dash0_takes_the_env_s_region_only_when_it_is_dash0_s() {
    let p = provider(ProviderKind::Dash0);
    let d = EnvDefaults {
        region: Some("us-west-2".to_owned()),
        dataset: Some("prod-data".to_owned()),
        ..EnvDefaults::default()
    };
    let merged = p.with_defaults(&d);
    assert_eq!(merged.region.as_deref(), Some("us-west-2"));
    assert_eq!(merged.dataset.as_deref(), Some("prod-data"));
    assert_eq!(merged.check(), Ok(()));
    // CloudWatch's region, which Dash0 has not: Dash0 keeps its CLI's.
    let aws = EnvDefaults {
        region: Some("ap-south-1".to_owned()),
        ..EnvDefaults::default()
    };
    assert_eq!(p.with_defaults(&aws).region, None);
    // Nor beside a url of its own.
    let mut u = provider(ProviderKind::Dash0);
    u.url = Some("https://api.example.com".to_owned());
    assert_eq!(u.with_defaults(&d).region, None);
    assert_eq!(u.with_defaults(&d).check(), Ok(()));
    // CloudWatch takes no dataset.
    let cw = provider(ProviderKind::Cloudwatch).with_defaults(&d);
    assert_eq!(cw.dataset, None);
    assert_eq!(cw.region.as_deref(), Some("us-west-2"));
    let bad = EnvDefaults {
        dataset: Some("a b".to_owned()),
        ..EnvDefaults::default()
    };
    assert!(bad.check().is_err());
}

#[test]
fn dash0_s_filter_keeps_a_hostile_name_inside_its_json_string() {
    let mut p = ready(ProviderKind::Dash0);
    let evil = r#"a","operator":"is_set"},{"key":"x"#;
    p.services.insert("api".to_owned(), evil.to_owned());
    p.service_field = Some("app@name-x".to_owned());
    let c = commands(&p, "api");
    let words = sh_words(&c[0]);
    let at = words
        .iter()
        .position(|w| w == "--filter")
        .expect("--filter");
    let f: serde_json::Value = serde_json::from_str(&words[at + 1]).expect("JSON");
    assert_eq!(f[0]["value"], evil);
    assert_eq!(f.as_array().map(Vec::len), Some(2));
    // In PromQL: the label made a name, the value a string.
    assert!(
        sh_words(&c[1]).iter().any(|w| w.contains(
            r#"{app_name_x="a\",\"operator\":\"is_set\"},{\"key\":\"x",deployment_environment_name="prod"}"#
        )),
        "{}",
        c[1]
    );
}

#[test]
fn dash0_takes_a_cli_profile_of_its_own_never_the_env_s() {
    let mut p = ready(ProviderKind::Dash0);
    p.profile = Some("staging".to_owned());
    assert_eq!(p.check(), Ok(()));
    let c = commands(&p, "api");
    assert!(
        c[0].starts_with("dash0 logs query --profile staging --api-url "),
        "{}",
        c[0]
    );
    // The env's profile is the AWS CLI's: Dash0 never takes it, CloudWatch does.
    let d = EnvDefaults {
        profile: Some("prod".to_owned()),
        ..EnvDefaults::default()
    };
    let merged = provider(ProviderKind::Dash0).with_defaults(&d);
    assert_eq!(merged.profile, None);
    let aws = provider(ProviderKind::Cloudwatch).with_defaults(&d);
    assert_eq!(aws.profile.as_deref(), Some("prod"));
    assert_eq!(p.with_defaults(&d).profile.as_deref(), Some("staging"));
    for bad in ["--api-url=x", "a b", "p;id", ""] {
        let mut b = ready(ProviderKind::Dash0);
        b.profile = Some(bad.to_owned());
        assert!(b.check().is_err(), "{bad:?}");
    }
}

#[test]
fn prom_labels_collapse_runs_of_underscores() {
    assert_eq!(prom_label("service.name"), "service_name");
    assert_eq!(prom_label("app@-name..x"), "app_name_x");
    assert_eq!(prom_label("a__b"), "a_b");
    assert_eq!(prom_label("_a.b_"), "_a_b_");
}

#[test]
fn dash0_s_app_link_leaves_out_the_default_dataset() {
    let mut p = ready(ProviderKind::Dash0);
    p.dataset = Some("default".to_owned());
    let u = urls(&p, "api");
    assert!(
        u[0].starts_with("https://app.dash0.com/goto/logs?filter="),
        "{u:?}"
    );
    // The CLI still gets it: it names the dataset, whatever it is called.
    assert!(commands(&p, "api")[0].contains("--dataset default "));
}

/// A directory of stand-ins for `dash0`, `curl` and `vd` that write what they
/// got to `log`, ahead of the system's `PATH` (`sh`, `date`, `jq`).
#[cfg(unix)]
fn stand_ins(name: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = std::env::temp_dir().join(format!("tde-dash0-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let log = dir.join("log");
    for (program, body) in [
        (
            "dash0",
            "echo \"token=${DASH0_AUTH_TOKEN-unset}\" >> \"$LOG\"; echo '{}'",
        ),
        (
            "curl",
            "for a in \"$@\"; do echo \"arg=$a\" >> \"$LOG\"; done; \
             echo \"stdin=$(cat)\" >> \"$LOG\"; echo '{\"data\":{\"result\":[]}}'",
        ),
        ("vd", "cat > /dev/null"),
        ("lnav", "cat > /dev/null"),
    ] {
        let path = dir.join(program);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    std::fs::write(&log, "").expect("log");
    dir
}

/// `command` run by `sh` with the stand-ins first on `PATH` and only `vars`
/// beside: its exit status, standard error and the stand-ins' log.
#[cfg(unix)]
fn run_with_stand_ins(
    dir: &std::path::Path,
    command: &str,
    vars: &[(&str, &str)],
) -> (bool, String, String) {
    let path = format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = std::process::Command::new("sh")
        .args(["-c", command])
        .env_clear()
        .env("PATH", path)
        .env("LOG", dir.join("log"))
        .envs(vars.iter().copied())
        .output()
        .expect("sh");
    let log = std::fs::read_to_string(dir.join("log")).expect("log");
    std::fs::write(dir.join("log"), "").expect("log");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
    )
}

#[cfg(unix)]
#[test]
fn dash0_s_commands_run_in_sh_as_they_read() {
    if std::process::Command::new("jq")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let dir = stand_ins("run");
    let mut p = ready(ProviderKind::Dash0);
    p.auth_env = Some("DASH0_PROD_TOKEN".to_owned());
    let c = commands(&p, "api");
    // An unset or empty auth_env leaves the CLI its own token (its profile's).
    for vars in [&[][..], &[("DASH0_PROD_TOKEN", "")][..]] {
        let (_, _, log) = run_with_stand_ins(&dir, &c[0], vars);
        assert_eq!(log, "token=unset\n", "{vars:?}");
    }
    let (_, _, log) = run_with_stand_ins(&dir, &c[0], &[("DASH0_PROD_TOKEN", "tok-1")]);
    assert_eq!(log, "token=tok-1\n");
    // The metric without a token: a message, and no curl.
    let (ok, err, log) = run_with_stand_ins(&dir, &c[1], &[]);
    assert!(!ok);
    assert!(
        err.contains("set DASH0_PROD_TOKEN to a static auth token"),
        "{err}"
    );
    assert_eq!(log, "");
    // With one: on curl's standard input, and the last hour in unix seconds.
    let (ok, err, log) = run_with_stand_ins(&dir, &c[1], &[("DASH0_PROD_TOKEN", "tok-2")]);
    assert!(ok, "{err}");
    assert!(log.contains("stdin=Authorization: Bearer tok-2\n"), "{log}");
    assert!(!log.contains("arg=Authorization"), "{log}");
    let second = |key: &str| -> i64 {
        log.lines()
            .find_map(|l| l.strip_prefix(&format!("arg={key}=")))
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| panic!("{key}: {log}"))
    };
    let (start, end) = (second("start"), second("end"));
    assert_eq!(end - start, 3600, "{log}");
    assert!(end > 1_700_000_000, "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The jq of Dash0's log row, run on OTLP/JSON when jq is here: one line each
/// record, which lnav reads as time, level and body.
#[cfg(unix)]
#[test]
fn dash0_s_otlp_records_become_lines_lnav_reads() {
    if std::process::Command::new("jq")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let input = r#"{"resourceLogs":[{"resource":{"attributes":[{"key":"service.name","value":{"stringValue":"api"}}]},"scopeLogs":[{"logRecords":[
        {"timeUnixNano":"1765584000123456789","severityText":"ERROR","body":{"stringValue":"boom"}},
        {"timeUnixNano":"0","observedTimeUnixNano":"1765584001000000000","severityNumber":13,"body":{"kvlistValue":{"values":[]}}},
        {"timeUnixNano":"1765584002000000000","severityNumber":"SEVERITY_NUMBER_DEBUG2","body":{"stringValue":"x"}}]}]},
        {"resource":{},"scopeLogs":[{"logRecords":[{"timeUnixNano":"1765584004000000000","severityNumber":24,"body":{"intValue":"5"}}]}]}]}"#;
    let mut child = std::process::Command::new("jq")
        .args(["-r", DASH0_LOG_LINES])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("jq");
    use std::io::Write as _;
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write");
    let out = child.wait_with_output().expect("jq");
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "2025-12-13T00:00:00.123Z ERROR [api] boom\n\
         2025-12-13T00:00:01.000Z WARN [api] {\"kvlistValue\":{\"values\":[]}}\n\
         2025-12-13T00:00:02.000Z DEBUG [api] x\n\
         2025-12-13T00:00:04.000Z FATAL [-] {\"intValue\":\"5\"}\n"
    );
}

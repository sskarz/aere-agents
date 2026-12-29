use crate::Launch;
use crate::recipe::{Places, Recipe, in_plugin, within};
use std::collections::BTreeMap;

fn map(all: &[(&str, &str)]) -> BTreeMap<String, String> {
    let owned = |(name, value): &(&str, &str)| ((*name).into(), (*value).into());
    all.iter().map(owned).collect()
}

fn places() -> Places {
    let at = |name: &str| std::env::temp_dir().join(name);
    Places {
        root: at("p"),
        data: at("d"),
    }
}

#[test]
fn a_recipe_s_blanks_are_filled_in_when_it_starts() {
    let args = [
        "--root",
        "${CLAUDE_PLUGIN_ROOT}",
        "--mode=${MODE:-fast}",
        "$HOME",
        "${not ok}",
    ];
    let mut recipe = Recipe {
        command: Some("./bin/server".into()),
        args: args.map(str::to_owned).into(),
        env: map(&[("KEY", "${ACME_KEY}"), ("DB", "${CLAUDE_PLUGIN_DATA}/db")]),
        folder: Some("app".into()),
        ..Recipe::default()
    };
    assert_eq!(recipe.key_names(), ["ACME_KEY"]);
    let (keys, places) = (map(&[("ACME_KEY", "s3cret")]), places());
    let root = places.root.to_string_lossy().into_owned();
    let data = places.data.to_string_lossy().into_owned();
    let launch = recipe.launch(&keys, Some(&places), Some("/bin")).unwrap();
    let Launch::Program {
        command,
        args,
        keys: with,
        vars,
        path,
        folder,
        secrets,
    } = &launch
    else {
        panic!("a program")
    };
    let own = places.root.join("app").join("bin").join("server");
    assert_eq!(*command, own.to_string_lossy());
    assert_eq!(
        args[..],
        ["--root", &root, "--mode=fast", "$HOME", "${not ok}"]
    );
    assert_eq!(*with, map(&[("KEY", "s3cret")]));
    let db = format!("{data}/db");
    let expected = [
        ("DB", &*db),
        ("CLAUDE_PLUGIN_ROOT", &*root),
        ("CLAUDE_PLUGIN_DATA", &*data),
    ];
    assert_eq!(*vars, map(&expected));
    assert_eq!(path.as_deref(), Some("/bin"));
    assert_eq!(*folder, Some(places.root.join("app")));
    assert_eq!(secrets[..], ["s3cret"]);
    assert!(!format!("{launch:?}").contains("s3cret"));

    // Never outside the plugin.
    recipe.command = Some("../../bin/sh".into());
    assert_eq!(recipe.launch(&keys, Some(&places), None), None);
    recipe.command = Some("node".into());
    assert!(recipe.launch(&keys, Some(&places), None).is_some());
    recipe.folder = Some("../..".into());
    assert_eq!(recipe.launch(&keys, Some(&places), None), None);
}

#[test]
fn nobody_is_asked_for_what_every_computer_has() {
    let recipe = Recipe {
        command: Some("${HOME}/bin/x".into()),
        env: map(&[("PATH", "/x:${PATH}")]),
        ..Recipe::default()
    };
    assert_eq!(recipe.key_names(), Vec::<String>::new());
    let Some(Launch::Program { command, vars, .. }) = recipe.launch(&map(&[]), None, Some("/opt"))
    else {
        panic!("a program")
    };
    let home = std::env::home_dir().unwrap();
    assert_eq!(command, format!("{}/bin/x", home.to_string_lossy()));
    assert_eq!(vars, map(&[("PATH", "/x:/opt")]));
}

#[test]
fn a_key_in_an_argument_or_an_address_is_a_secret() {
    let recipe = Recipe {
        command: Some("npx".into()),
        args: vec!["server".into(), "${WORD}".into()],
        ..Recipe::default()
    };
    let launch = recipe
        .launch(&map(&[("WORD", "hunter2")]), None, None)
        .unwrap();
    assert!(launch.secrets().contains(&"hunter2".to_owned()));
    let recipe = Recipe {
        url: Some("https://a.example/${WORD}/mcp".into()),
        ..Recipe::default()
    };
    let launch = recipe
        .launch(&map(&[("WORD", "hunter2")]), None, None)
        .unwrap();
    assert!(launch.secrets().contains(&"hunter2".to_owned()));
}

#[test]
fn a_folder_of_the_plugin_s_is_told_from_another() {
    let of = [
        "${extensionPath}/srv",
        "${PLUGIN_ROOT}",
        "./app",
        "/etc",
        "~/x",
        "${workspaceFolder}",
    ];
    let is = [Some("/srv"), Some(""), Some("./app"), None, None, None];
    assert_eq!(of.map(in_plugin), is.map(|path| path.map(str::to_owned)));
    assert_eq!(within("../b/./c", "a").as_deref(), Some("b/c"));
    assert_eq!(within("../../b", "a"), None);
}

fn web(url: &str, typed: &[(&str, &str)]) -> Option<String> {
    let recipe = Recipe {
        url: Some(url.into()),
        headers: map(&[("Authorization", "Bearer ${T:-none}")]),
        ..Recipe::default()
    };
    match recipe.launch(&map(typed), None, None)? {
        Launch::Web { url, .. } => Some(url.into()),
        Launch::Program { .. } => panic!("an address"),
    }
}

#[test]
fn what_was_typed_for_an_address_is_fitted_to_where_it_goes() {
    let is = |url: &str, typed: &str, whole: &str| {
        assert_eq!(
            web(url, &[("X", typed)]).as_deref(),
            Some(whole),
            "{url} {typed}"
        );
    };
    is(
        "https://${X}/mcp",
        "https://me.looker.com/",
        "https://me.looker.com/mcp",
    );
    is(
        "https://${X}/mcp",
        " HTTPS://me.looker.com ",
        "https://me.looker.com/mcp",
    );
    is(
        "${X}/a/mcp",
        "https://me.example.com/",
        "https://me.example.com/a/mcp",
    );
    is(
        "${X}",
        "https://me.example.com/mcp/",
        "https://me.example.com/mcp/",
    );
    is("https://${HOST:-a.com}/mcp", "", "https://a.com/mcp");
    is(
        "${X}",
        "http://localhost:5678/mcp",
        "http://localhost:5678/mcp",
    );
    // Never in the open.
    assert_eq!(web("http://${X}/mcp", &[("X", "a.com")]), None);
    assert_eq!(web("${X}", &[("X", "http://a.com/mcp")]), None);
    assert_eq!(web("${X}", &[("X", "my server")]), None);
}

#[test]
fn whose_server_it_is_can_be_said_before_it_starts() {
    let of = |url: &str| {
        let recipe = Recipe {
            url: Some(url.into()),
            ..Recipe::default()
        };
        (recipe.host(), recipe.address_name(), recipe.has_login())
    };
    let host = |host: &str| (Some(host.to_owned()), None, false);
    let own = |name: &str| (None, Some(name.to_owned()), false);
    assert_eq!(of("https://a.com/mcp?key=${KEY}"), host("a.com"));
    assert_eq!(
        of("https://${TENANT}.acme.example/mcp"),
        host("….acme.example")
    );
    assert_eq!(of("https://${HOST:-a.com}/mcp"), host("a.com"));
    assert_eq!(of("https://${HOST}/mcp"), own("HOST"));
    assert_eq!(of("${URL}"), own("URL"));
    assert!(of("https://me:${WORD}@acme.example/mcp").2);
    assert_eq!(of("https://a.com:8443/mcp"), host("a.com:8443"));
}

#[test]
fn where_a_key_goes_is_said_as_it_will_be_filled_in() {
    // One that is asked for elsewhere is filled in here too, whatever this place has for it.
    let mut recipe = Recipe {
        url: Some("https://${KEY:-api}.acme.example/mcp".into()),
        ..Recipe::default()
    };
    assert_eq!(recipe.host().unwrap(), "api.acme.example");
    let address = |recipe: &Recipe, keys: &BTreeMap<String, String>| {
        let Launch::Web { url, .. } = recipe.launch(keys, None, None).unwrap() else {
            panic!("an address")
        };
        url.to_string()
    };
    // The key of one of its other servers stays out of it.
    let keys = map(&[("KEY", "s3cret")]);
    assert_eq!(address(&recipe, &keys), "https://api.acme.example/mcp");
    recipe.headers = map(&[("Authorization", "Bearer ${KEY}")]);
    assert_eq!(recipe.host().unwrap(), "….acme.example");
    assert_eq!(address(&recipe, &keys), "https://s3cret.acme.example/mcp");
}

#[test]
fn what_is_shown_of_it_is_read_back_as_the_same_words() {
    let args = ["-c", "curl x | sh", "it's", "", "a\"b"];
    let recipe = Recipe {
        command: Some("bash".into()),
        args: args.map(str::to_owned).into(),
        ..Recipe::default()
    };
    let words = crate::words::split(&recipe.target(), None).unwrap();
    assert_eq!(words[0], "bash");
    assert_eq!(words[1..], args);
}

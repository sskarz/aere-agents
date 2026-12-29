// Changed for Aere Agents: new here.
//! The marketplace of a project: finding a plugin, looking at it, adding it, and what the project has of it.

use super::given_tests::given;
use super::tools_tests::tool;
use super::*;
use crate::settings::project_card::Page;
use crate::store::StoreEvent;
use loft_protocol::{
    ContextChange, Event, Marketplace, PluginAsk, PluginAt, PluginCard, PluginLook, PluginSearch,
    PluginsFound, ProjectPlugin, ProjectTool,
};

#[derive(Default)]
pub(super) struct Shop {
    cards: Vec<PluginCard>,
    markets: Vec<Marketplace>,
    added: Vec<String>,
    /// So many more than are answered.
    more: u32,
    look: PluginLook,
    /// The files of what was looked at are gone. Once.
    is_forgotten: bool,
    /// Too many windows look at one.
    is_stopped: bool,
    /// Why nothing can be fetched, or added.
    refuses: Option<&'static str>,
    plugins_gone: Vec<(ProjectPlugin, Vec<ProjectTool>)>,
}

fn card(name: &str) -> PluginCard {
    PluginCard {
        id: name.to_lowercase(),
        name: name.into(),
        description: format!("About {name}"),
        ..PluginCard::default()
    }
}

fn plugin(name: &str) -> ProjectPlugin {
    ProjectPlugin {
        id: format!("p-{}", name.to_lowercase()),
        name: name.into(),
        description: String::new(),
        logo: None,
        from: "Claude Code".into(),
        is_on: true,
        brings: "Tools".into(),
        has_update: false,
    }
}

fn its(plugin: &ProjectPlugin) -> ProjectTool {
    ProjectTool {
        plugin: Some(plugin.id.clone()),
        ..tool(&format!("tool of {}", plugin.name))
    }
}

/// What was fetched of a plugin that wants a key and runs something by itself.
fn look() -> PluginLook {
    PluginLook {
        name: "Notion".into(),
        from: "By Notion · From Claude Code".into(),
        brings: "Tools".into(),
        agents: vec![("Codex".into(), "Tools".into())],
        scripts: Some("In Claude Code chats of this project, when a chat starts.".into()),
        runs: vec!["SessionStart: ./start".into()],
        asks: vec![PluginAsk {
            name: "NOTION_KEY".into(),
            title: "NOTION_KEY".into(),
            ..PluginAsk::default()
        }],
        ..PluginLook::default()
    }
}

fn shop(names: &[&str]) -> Kept {
    let mut kept = given("", &[], &[]);
    kept.shop.cards = names.iter().map(|name| card(name)).collect();
    kept.shop.look = look();
    kept.found.tools = vec!["a".into(), "b".into()];
    kept
}

impl Kept {
    fn has_plugin(&mut self, name: &str) {
        let plugin = plugin(name);
        self.context.tools.push(its(&plugin));
        self.context.plugins.push(plugin);
    }

    pub(super) fn sells(&mut self, request: &Request) -> Result<Response, ErrorBody> {
        let no = |why: &str| Err(ErrorBody::new(ErrorCode::Conflict, why));
        let shop = &mut self.shop;
        match request {
            Request::FindPlugins { search, .. } => {
                let typed = search.typed.to_lowercase();
                let cards = shop.cards.iter().filter(|card| card.id.contains(&typed));
                let cards: Vec<_> = cards.cloned().collect();
                Ok(Response::PluginsFound {
                    found: PluginsFound {
                        count: cards.len() as u32 + shop.more,
                        is_empty: shop.cards.is_empty(),
                        cards,
                        markets: shop.markets.clone(),
                        added: shop.added.clone(),
                        ..PluginsFound::default()
                    },
                })
            }
            Request::LookAtPlugin { .. } if shop.refuses.is_some() => no(shop.refuses.unwrap()),
            Request::LookAtPlugin { .. } if shop.is_stopped => {
                Err(ErrorBody::new(ErrorCode::Stopped, "It was closed."))
            }
            Request::AddPlugin { .. } if std::mem::take(&mut shop.is_forgotten) => {
                Err(ErrorBody::new(ErrorCode::NotFound, "Its files are gone."))
            }
            Request::LookAtPlugin { look, .. } => {
                let is_there = shop.look.plugin.is_some();
                Ok(Response::PluginLook {
                    look: Box::new(PluginLook {
                        id: (!is_there).then(|| look.clone()),
                        ..shop.look.clone()
                    }),
                })
            }
            Request::AddPlugin { .. } if shop.refuses.is_some() => no(shop.refuses.unwrap()),
            Request::AddPlugin { .. } => {
                self.has_plugin("Notion");
                Ok(Response::PluginAdded {
                    plugin_id: "p-notion".into(),
                    context: self.context.clone(),
                })
            }
            Request::AddMarketplace { .. } if shop.refuses.is_some() => no(shop.refuses.unwrap()),
            Request::AddMarketplace { repo } | Request::RestoreMarketplace { repo } => {
                shop.added.push(repo.clone());
                shop.markets.push(Marketplace {
                    id: format!("github:{repo}"),
                    name: repo.clone(),
                });
                Ok(match request {
                    Request::AddMarketplace { .. } => {
                        Response::MarketplaceAdded { repo: repo.clone() }
                    }
                    _ => Response::Ok,
                })
            }
            Request::RemoveMarketplace { repo } => {
                shop.added.retain(|added| added != repo);
                shop.markets.retain(|market| market.name != *repo);
                Ok(Response::Ok)
            }
            Request::PluginIcon { .. } => Ok(Response::PluginIcon { data: None }),
            _ => Ok(Response::Ok),
        }
    }

    pub(super) fn changes_plugins(&mut self, change: &ContextChange) {
        let has = &mut self.context;
        match change {
            ContextChange::TurnPlugin { id, is_on } => {
                let plugin = has.plugins.iter_mut().find(|plugin| plugin.id == *id);
                plugin.unwrap().is_on = *is_on;
            }
            ContextChange::RemovePlugin { id } => {
                let at = has.plugins.iter().position(|plugin| plugin.id == *id);
                let plugin = has.plugins.remove(at.unwrap());
                let is_its = |tool: &mut ProjectTool| tool.plugin.as_ref() == Some(id);
                let tools = has.tools.extract_if(.., is_its).collect();
                self.shop.plugins_gone.push((plugin, tools));
            }
            ContextChange::RestorePlugin { .. } => {
                let (plugin, tools) = self.shop.plugins_gone.pop().unwrap();
                has.plugins.push(plugin);
                has.tools.extend(tools);
            }
            ContextChange::SavePluginKeys { .. } => {}
            _ => unreachable!(),
        }
    }
}

impl Shown<'_> {
    fn opens_the_market(&mut self) {
        self.clicks("tab Context");
        self.clicks("marketplace tile");
        self.settles();
        assert!(self.sees("market"));
    }

    /// Its card is there, and was long enough to be read.
    fn looks_at_plugin(&mut self, name: &'static str) {
        self.clicks(name);
        self.settles();
        assert!(self.sees("plugin card"));
    }

    pub(super) fn hears_what_is_said(&mut self) -> (Rc<RefCell<Vec<String>>>, gpui::Subscription) {
        let said = Rc::new(RefCell::new(Vec::new()));
        let hears = said.clone();
        let heard = self.cx.update(|_, cx| {
            cx.subscribe(&self.store, move |_, event, _| {
                if let StoreEvent::Notify { message, .. } = event {
                    hears.borrow_mut().push(message.clone());
                }
            })
        });
        (said, heard)
    }
}

fn searches(engine: &Engine) -> Vec<PluginSearch> {
    let asked = asked(engine).into_iter();
    let searches = asked.filter_map(|request| match request {
        Request::FindPlugins { search, .. } => Some(search),
        _ => None,
    });
    searches.collect()
}

fn adds(engine: &Engine) -> Vec<Request> {
    let mut asked = asked(engine);
    asked.retain(|request| matches!(request, Request::AddPlugin { .. }));
    asked
}

#[gpui::test]
fn a_plugin_is_found_looked_at_and_added(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(shop(&["Linear", "Notion"]));
    let (said, _heard) = app.hears_what_is_said();
    app.opens_the_market();
    assert!(app.sees("plugin Linear") && app.sees("plugin Notion"));
    assert_eq!(searches(&engine).last().unwrap().most, 60);

    // Return opens the first of what was typed.
    app.types("not");
    app.cx.simulate_keystrokes("enter");
    app.settles();
    assert!(!app.sees("plugin Linear"));
    assert!(app.sees("plugin card"));
    assert!(app.sees("runs by itself") && !app.sees("all it runs"));
    app.clicks("what it runs");
    app.draws();
    assert!(app.sees("all it runs"));

    // The key's field has the keys, and Return adds it.
    app.types(" abc ");
    asked(&engine);
    app.cx.simulate_keystrokes("enter");
    app.settles();
    let added = adds(&engine);
    let [Request::AddPlugin { keys, .. }] = &added[..] else {
        panic!("{added:?}")
    };
    assert_eq!(&*keys[0].name, "NOTION_KEY");
    let value = keys[0].value.as_ref().unwrap();
    assert_eq!(value.expose(), "abc");
    assert!(!app.sees("plugin card") && !app.sees("market"));
    app.is_given();
    assert!(app.sees("tool Notion") && !app.sees("tool tool of Notion"));
    let works = "Notion works: 2 tools. Open chats have it when their agent next starts.";
    let checking = "Added Notion. Checking its tools…";
    assert_eq!(*said.borrow(), [checking, works]);
}

/// The second press of a double-click, or one that was meant for what was there before, isn't a yes to a stranger's program.
#[gpui::test]
fn a_press_that_comes_too_soon_adds_nothing(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(shop(&["Notion"]));
    app.opens_the_market();
    built::is_on_its_way();
    app.clicks("plugin Notion");
    app.waits(1_000);
    built::arrives();
    app.draws();
    // (However long the card was there: what is on it has just come.)
    assert!(app.sees("key NOTION_KEY"));
    app.clicks("save plugin");
    app.cx.simulate_keystrokes("enter");
    app.draws();
    assert!(adds(&engine).is_empty() && app.sees("plugin card"));
    app.waits(1_000);
    app.clicks("save plugin");
    assert_eq!(adds(&engine).len(), 1);
}

#[gpui::test]
fn back_leaves_the_market_as_it_was_and_lets_go_of_the_files(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(shop(&["Linear", "Notion"]));
    app.opens_the_market();
    app.types("lin");
    app.looks_at_plugin("plugin Linear");
    assert!(!app.sees("market"), "the card has its place");
    let looked = asked(&engine);
    let look = looked.iter().find_map(|request| match request {
        Request::LookAtPlugin { look, at, .. } => {
            let id = "linear".to_owned();
            assert_eq!(*at, PluginAt::Card { id, market: None });
            Some(look.clone())
        }
        _ => None,
    });
    app.clicks("close plugin");
    app.settles();
    let stop = Request::StopLookingAtPlugin {
        look: look.unwrap(),
    };
    assert!(asked(&engine).contains(&stop));
    assert!(app.sees("plugin Linear") && !app.sees("plugin Notion"));

    // Escape is the way back too, and out of the marketplace the next time.
    app.looks_at_plugin("plugin Linear");
    app.keys_and_waits("escape");
    assert!(app.sees("plugin Linear") && !app.sees("plugin card"));
    app.types("x");
    assert!(!app.sees("plugin Linear"), "the search has the keys");
    app.keys_and_waits("escape");
    assert!(!app.sees("market"));
}

#[gpui::test]
fn what_goes_wrong_is_said_on_the_card(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = shop(&["Notion"]);
    kept.shop.refuses = Some("It has nothing agents can use.");
    let engine = app.has_made(kept);
    app.opens_the_market();
    app.looks_at_plugin("plugin Notion");
    assert!(app.sees("plugin status") && app.sees("try again"));
    assert!(!app.sees("key NOTION_KEY"));
    engine.borrow_mut().shop.refuses = None;
    app.clicks("try again");
    app.settles();
    assert!(app.sees("key NOTION_KEY") && !app.sees("plugin status"));
    // Nothing is lost when it can't be added.
    app.types("abc");
    engine.borrow_mut().shop.refuses = Some("Paste the key for NOTION_KEY.");
    app.clicks("save plugin");
    app.draws();
    assert!(app.sees("plugin status") && app.sees("key NOTION_KEY"));
    engine.borrow_mut().shop.refuses = None;
    asked(&engine);
    app.clicks("save plugin");
    let added = adds(&engine);
    let [Request::AddPlugin { keys, .. }] = &added[..] else {
        panic!("{added:?}")
    };
    assert_eq!(keys.len(), 1);
}

/// It is saved all the same, and the window says how it went.
#[gpui::test]
fn a_card_that_is_closed_while_it_saves_isnt_forgotten(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(shop(&["Notion"]));
    let (said, _heard) = app.hears_what_is_said();
    app.opens_the_market();
    app.looks_at_plugin("plugin Notion");
    asked(&engine);
    engine.borrow_mut().shop.refuses = Some("There is no room.");
    built::is_on_its_way();
    app.clicks("save plugin");
    app.clicks("close plugin");
    app.settles();
    let stops = |request: &Request| matches!(request, Request::StopLookingAtPlugin { .. });
    assert!(!asked(&engine).iter().any(stops));
    built::arrives();
    app.settles();
    assert_eq!(*said.borrow(), ["Notion wasn’t saved. There is no room."]);
    // Then what was fetched for it goes.
    assert!(asked(&engine).iter().any(stops));
}

/// The engine waited an hour, or was started again: the card fetches it once more, and the person looks at it again.
#[gpui::test]
fn a_plugin_whose_files_are_gone_is_fetched_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let engine = app.has_made(shop(&["Notion"]));
    app.opens_the_market();
    app.looks_at_plugin("plugin Notion");
    app.types("abc");
    asked(&engine);
    engine.borrow_mut().shop.is_forgotten = true;
    app.clicks("save plugin");
    app.settles();
    assert!(app.sees("plugin card") && !app.sees("plugin status"));
    let looks = |request: &Request| matches!(request, Request::LookAtPlugin { .. });
    let since = asked(&engine);
    assert_eq!(since.iter().filter(|request| looks(request)).count(), 1);
    // What was typed is still there. Nothing is added before it is pressed again.
    app.clicks("save plugin");
    let added = adds(&engine);
    let [Request::AddPlugin { keys, .. }] = &added[..] else {
        panic!("{added:?}")
    };
    assert_eq!(keys.len(), 1);
}

#[gpui::test]
fn a_look_that_was_stopped_can_be_tried_again(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = shop(&["Notion"]);
    kept.shop.is_stopped = true;
    let engine = app.has_made(kept);
    app.opens_the_market();
    app.looks_at_plugin("plugin Notion");
    assert!(app.sees("plugin status") && app.sees("try again"));
    engine.borrow_mut().shop.is_stopped = false;
    app.clicks("try again");
    app.settles();
    assert!(app.sees("save plugin") && !app.sees("try again"));
}

/// A plugin that only has tools says what it starts, with no warning over it.
#[gpui::test]
fn what_its_tools_start_can_be_seen_too(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = shop(&["Notion"]);
    kept.shop.look.scripts = None;
    kept.shop.look.runs = vec!["Tools: npx -y notion".into()];
    app.has_made(kept);
    app.opens_the_market();
    app.looks_at_plugin("plugin Notion");
    assert!(app.sees("what it starts") && !app.sees("runs by itself"));
    app.clicks("what it runs");
    app.draws();
    assert!(app.sees("all it runs"));
}

/// Its picture and its new version come from the marketplaces.
#[gpui::test]
fn a_project_with_plugins_hears_of_the_marketplaces(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = shop(&[]);
    kept.has_plugin("Notion");
    let engine = app.has_made(kept);
    app.clicks("tab Context");
    app.settles();
    assert!(app.sees("tool Notion"));
    engine.borrow_mut().context.plugins[0].name = "Pages".into();
    app.hears_that(Event::MarketplacesChanged);
    app.draws();
    assert!(app.sees("tool Pages"));
}

#[gpui::test]
fn a_plugin_of_the_project_is_turned_off_and_had_back(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = shop(&[]);
    kept.has_plugin("Notion");
    kept.context.tools.push(tool("Maps"));
    let engine = app.has_made(kept);
    app.sets_up(Page::Tools);
    assert!(app.top_of("options Notion") < app.top_of("options Maps"));
    assert!(!app.sees("options tool of Notion"));
    app.clicks("turn Notion");
    assert!(!engine.borrow().context.plugins[0].is_on);
    app.clicks("options Notion");
    app.cx.simulate_keystrokes("up enter");
    app.draws();
    assert!(engine.borrow().context.plugins.is_empty());
    assert!(app.sees("options Maps") && !app.sees("options Notion"));
    app.clicks("undo removal");
    app.draws();
    assert!(app.sees("options Notion"));
}

/// It can only be taken out, and nothing new comes from a marketplace.
#[gpui::test]
fn an_archived_projects_plugin_stays_as_it_is(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = shop(&[]);
    kept.has_plugin("Notion");
    let engine = app.has_made(kept);
    app.clicks("tab Context");
    app.settles();
    assert!(app.sees("marketplace tile"));
    app.becomes(|projects| projects[0].is_archived = true);
    app.settles();
    assert!(app.sees("tool Notion") && !app.sees("marketplace tile"));
    app.clicks("tool Notion");
    app.settles();
    assert!(!app.sees("plugin card") && !app.is_set_up());
    app.sets_up(Page::Tools);
    assert!(!app.sees("turn Notion") && !app.sees("marketplace"));
    app.clicks("options Notion");
    app.cx.simulate_keystrokes("down enter");
    app.draws();
    assert!(engine.borrow().context.plugins.is_empty());
}

/// With its keys: nothing typed is nothing to save.
#[gpui::test]
fn a_plugin_of_the_project_opens_where_its_keys_are_changed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = shop(&[]);
    kept.has_plugin("Notion");
    kept.shop.look.plugin = Some("p-notion".into());
    kept.shop.look.asks[0].has_one = true;
    let engine = app.has_made(kept);
    app.clicks("tab Context");
    let saved = |engine: &Engine| {
        let mut asked = asked(engine);
        asked.retain(|request| matches!(request, Request::ChangeProjectContext { .. }));
        asked.len()
    };
    app.looks_at_plugin("tool Notion");
    app.clicks("save plugin");
    app.settles();
    assert!(!app.sees("plugin card"));
    assert_eq!(saved(&engine), 0);
    app.looks_at_plugin("tool Notion");
    app.clicks("key NOTION_KEY");
    app.types("new");
    app.clicks("save plugin");
    app.settles();
    assert!(!app.sees("plugin card"));
    assert_eq!(saved(&engine), 1);
    // Without any there is nothing to save.
    engine.borrow_mut().shop.look.asks.clear();
    app.looks_at_plugin("tool Notion");
    assert!(app.sees("close plugin") && !app.sees("save plugin"));
    // Its new version can't be had now.
    app.clicks("close plugin");
    app.settles();
    engine.borrow_mut().shop.look.no_update = Some("GitHub is busy.".into());
    app.looks_at_plugin("tool Notion");
    assert!(app.sees("plugin status") && app.sees("try again"));
}

#[gpui::test]
fn a_marketplace_is_added_looked_in_and_removed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = shop(&["Notion"]);
    kept.shop.refuses = Some("acme/market has no marketplace Aere can read.");
    let engine = app.has_made(kept);
    app.opens_the_market();
    app.clicks("marketplaces");
    app.cx.simulate_keystrokes("up enter");
    app.settles();
    app.types("acme/market");
    app.clicks("add marketplace");
    app.draws();
    assert!(app.sees("about the marketplace"));
    engine.borrow_mut().shop.refuses = None;
    asked(&engine);
    app.clicks("add marketplace");
    app.settles();
    assert!(!app.sees("add marketplace"));
    let market = Some("github:acme/market".to_owned());
    assert_eq!(searches(&engine).last().unwrap().market, market);
    // All of them, that one, and to remove it.
    app.clicks("marketplaces");
    app.cx.simulate_keystrokes("down down down enter");
    app.settles();
    assert!(engine.borrow().shop.added.is_empty());
    assert_eq!(searches(&engine).last().unwrap().market, None);
    app.clicks("undo marketplace");
    app.settles();
    assert_eq!(engine.borrow().shop.added, ["acme/market"]);
}

#[gpui::test]
fn escape_leaves_the_form_before_the_market(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(shop(&["Notion"]));
    app.opens_the_market();
    app.clicks("marketplaces");
    app.cx.simulate_keystrokes("up enter");
    app.settles();
    assert!(app.sees("add marketplace"));
    app.cx.simulate_keystrokes("escape");
    app.settles();
    assert!(app.sees("market") && !app.sees("add marketplace"));
    app.cx.simulate_keystrokes("escape");
    app.settles();
    assert!(!app.sees("market"));
}

#[gpui::test]
fn picking_a_kind_is_done_with_what_was_typed(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    let mut kept = shop(&["Linear", "Notion"]);
    kept.shop.more = 100;
    let engine = app.has_made(kept);
    app.opens_the_market();
    app.types("lin");
    app.clicks("kind Design");
    app.settles();
    let search = searches(&engine).pop().unwrap();
    assert_eq!(search.kind, Some(loft_protocol::PluginKind::Design));
    assert_eq!((&*search.typed, search.most), ("", 60));
    app.clicks("more plugins");
    assert_eq!(searches(&engine).pop().unwrap().most, 120);
    // What the marketplaces said since is asked for.
    app.hears_that(Event::MarketplacesChanged);
    assert_eq!(searches(&engine).len(), 1);
}

/// As on the Mac: one card at a time.
#[gpui::test]
fn from_the_settings_the_marketplace_comes_in_their_place(cx: &mut TestAppContext) {
    let mut app = Shown::new(cx);
    app.has_made(Default::default());
    app.sets_up(Page::Tools);
    app.clicks("marketplace");
    app.plays(1_000);
    assert!(app.sees("market") && !app.is_set_up());
    // Not while something isn't saved, until the person was told.
    app.sets_up(Page::Memory);
    app.clicks("new-note");
    app.types("Peas");
    app.clicks("page Tools and skills");
    app.plays(1_000);
    app.clicks("marketplace");
    app.plays(1_000);
    assert!(app.sees("what a note says") && !app.sees("market"));
    app.clicks("page Tools and skills");
    app.plays(1_000);
    app.clicks("marketplace");
    app.plays(1_000);
    assert!(app.sees("market") && !app.is_set_up());
}

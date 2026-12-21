use std::collections::HashMap;

use mlua::Function;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::*;
use crate::props::{Length, Props};

/// A host tree built only from the ops, like the Bevy side keeps it.
#[derive(Default)]
struct Host {
    nodes: HashMap<HostId, (String, Props, Vec<HostId>)>,
}

impl Host {
    fn apply(&mut self, ops: &[HostOp]) {
        self.nodes.entry(ROOT).or_insert_with(|| ("root".into(), Props::default(), Vec::new()));
        for op in ops {
            match op {
                HostOp::Create { id, kind } => {
                    assert!(self.nodes.insert(*id, (kind.clone(), Props::default(), Vec::new())).is_none(), "node {id} created twice");
                }
                HostOp::Props { id, props } => self.nodes.get_mut(id).expect("props for a live node").1 = (**props).clone(),
                HostOp::Children { id, children } => {
                    for c in children {
                        assert!(self.nodes.contains_key(c), "child {c} of {id} doesn't exist");
                    }
                    self.nodes.get_mut(id).expect("children for a live node").2 = children.clone();
                }
                HostOp::Destroy { id } => self.destroy(*id),
            }
        }
    }

    fn destroy(&mut self, id: HostId) {
        let (_, _, children) = self.nodes.remove(&id).expect("destroying a live node");
        for c in children {
            self.destroy(c);
        }
    }

    /// The node whose `name` prop is `name`.
    fn named(&self, name: &str) -> HostId {
        *self.nodes.iter().find(|(_, (_, p, _))| p.common.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no node named {name}")).0
    }

    fn children(&self, id: HostId) -> Vec<HostId> {
        self.nodes[&id].2.clone()
    }

    fn text(&self, id: HostId) -> String {
        self.nodes[&id].1.text().and_then(|t| t.text.clone()).unwrap_or_default()
    }

    fn texts(&self, id: HostId) -> Vec<String> {
        self.children(id).into_iter().map(|c| self.text(c)).collect()
    }
}

fn app(rt: &Runtime, source: &str) -> Function {
    rt.lua().load(source).set_name("@ui/app.luau").eval::<Function>().unwrap()
}

fn mount(source: &str) -> (Runtime, Host) {
    let rt = Runtime::new().unwrap();
    rt.set_binding("items", vec!["a", "b", "c"]);
    let f = app(&rt, source);
    rt.mount(f);
    let mut host = Host::default();
    host.apply(&rt.update(0.0));
    assert_eq!(rt.take_errors(), Vec::<String>::new());
    (rt, host)
}

const LIST: &str = r#"
    local function List()
        local items = game.items()
        local children = {}
        for _, k in items do
            table.insert(children, h("text", { key = k }, k))
        end
        return h("node", { name = "list" }, children)
    end
    return List
"#;

#[test]
fn keyed_reorder_moves_nodes_without_recreating_them() {
    let (rt, mut host) = mount(LIST);
    let list = host.named("list");
    let before = host.children(list);
    assert_eq!(host.texts(list), ["a", "b", "c"]);

    rt.set_binding("items", vec!["c", "a", "b"]);
    let ops = rt.update(0.1);
    host.apply(&ops);
    assert_eq!(host.texts(list), ["c", "a", "b"]);
    assert_eq!(host.children(list), [before[2], before[0], before[1]]);
    assert!(ops.iter().all(|op| matches!(op, HostOp::Children { .. })), "a reorder only reorders: {ops:?}");
}

#[test]
fn inserting_and_removing_keyed_items_touches_only_those_items() {
    let (rt, mut host) = mount(LIST);
    let list = host.named("list");
    let before = host.children(list);

    rt.set_binding("items", vec!["a", "x", "b", "c"]);
    let ops = rt.update(0.1);
    host.apply(&ops);
    assert_eq!(host.texts(list), ["a", "x", "b", "c"]);
    let after = host.children(list);
    assert_eq!([after[0], after[2], after[3]], [before[0], before[1], before[2]]);
    assert_eq!(ops.iter().filter(|op| matches!(op, HostOp::Create { .. })).count(), 1);

    rt.set_binding("items", vec!["x", "b", "c"]);
    let ops = rt.update(0.2);
    host.apply(&ops);
    assert_eq!(host.texts(list), ["x", "b", "c"]);
    assert!(ops.contains(&HostOp::Destroy { id: before[0] }));
    assert!(!ops.iter().any(|op| matches!(op, HostOp::Create { .. })));
}

#[test]
fn a_changed_prop_resends_only_that_node() {
    let (rt, mut host) = mount(
        r#"
        local function Bar()
            local w = game.items()[1] == "a" and 50 or 80
            return h("node", { name = "bar" }, {
                h("node", { name = "fill", width = w }),
                h("node", { name = "rest", width = 10 }),
            })
        end
        return Bar
        "#,
    );
    let fill = host.named("fill");
    assert_eq!(host.nodes[&fill].1.layout.width, Some(Length::Px(50.0)));

    rt.set_binding("items", vec!["z"]);
    let ops = rt.update(0.1);
    host.apply(&ops);
    assert_eq!(host.nodes[&fill].1.layout.width, Some(Length::Px(80.0)));
    assert_eq!(ops.len(), 1, "{ops:?}");
    assert!(matches!(&ops[0], HostOp::Props { id, .. } if *id == fill));
}

#[derive(Serialize)]
struct Step {
    step: i32,
}

#[test]
fn a_click_handler_updates_state_and_re_renders() {
    let (rt, mut host) = mount(
        r#"
        local function Counter()
            local count, set_count = use_state(0)
            return h("node", { name = "button", on_click = function(e) set_count(count + e.step) end }, {
                h("text", { name = "label" }, "clicked " .. count),
            })
        end
        return Counter
        "#,
    );
    let button = host.named("button");
    assert_eq!(host.text(host.named("label")), "clicked 0");
    assert!(rt.dispatch(button, "click", &Step { step: 2 }));
    assert!(rt.dispatch(button, "click", &Step { step: 2 }));
    host.apply(&rt.update(0.1));
    // Both clicks saw `count` from the same render, so the second also set 0 + 2.
    assert_eq!(host.text(host.named("label")), "clicked 2");
    assert!(!rt.dispatch(button, "right_click", &()), "no right_click handler");
}

#[test]
fn functional_state_updates_compose() {
    let (rt, mut host) = mount(
        r#"
        local function Counter()
            local count, set_count = use_state(0)
            return h("text", { name = "label", on_click = function() set_count(function(c) return c + 1 end) end }, tostring(count))
        end
        return Counter
        "#,
    );
    let label = host.named("label");
    rt.dispatch(label, "click", &());
    rt.dispatch(label, "click", &());
    host.apply(&rt.update(0.1));
    assert_eq!(host.text(label), "2");
}

#[test]
fn bindings_drive_re_renders_of_their_readers() {
    let rt = Runtime::new().unwrap();
    rt.set_binding("credits", 100);
    rt.set_binding("power", 5);
    rt.lua().globals().set("renders", rt.lua().create_table().unwrap()).unwrap();
    let f = app(
        &rt,
        r#"
        local function Credits()
            renders.credits = (renders.credits or 0) + 1
            return h("text", { name = "credits" }, "$" .. game.credits())
        end
        local function Power()
            renders.power = (renders.power or 0) + 1
            return h("text", { name = "power" }, tostring(game.power()))
        end
        local function App()
            return h("node", {}, { h(Credits), h(Power) })
        end
        return App
        "#,
    );
    rt.mount(f);
    let mut host = Host::default();
    host.apply(&rt.update(0.0));
    let renders = |rt: &Runtime| -> (i64, i64) {
        let t: mlua::Table = rt.lua().globals().get("renders").unwrap();
        (t.get("credits").unwrap(), t.get("power").unwrap())
    };
    assert_eq!(renders(&rt), (1, 1));
    assert_eq!(host.text(host.named("credits")), "$100");

    rt.set_binding("credits", 250);
    host.apply(&rt.update(0.1));
    assert_eq!(renders(&rt), (2, 1));
    assert_eq!(host.text(host.named("credits")), "$250");

    // Publishing an equal value is not a change.
    rt.set_binding("power", 5);
    host.apply(&rt.update(0.2));
    assert_eq!(renders(&rt), (2, 1));
    assert_eq!(rt.take_errors(), Vec::<String>::new());
}

#[test]
fn children_with_unchanged_props_skip_re_rendering() {
    let rt = Runtime::new().unwrap();
    rt.set_binding("tick", 0);
    rt.lua().globals().set("renders", 0).unwrap();
    let f = app(
        &rt,
        r#"
        local function Child(props)
            renders += 1
            return h("text", { name = "child" }, props.label)
        end
        local function Parent()
            local tick = game.tick()
            return h("node", { name = "parent", width = tick }, { h(Child, { label = "same" }) })
        end
        return Parent
        "#,
    );
    rt.mount(f);
    let mut host = Host::default();
    host.apply(&rt.update(0.0));
    rt.set_binding("tick", 1);
    host.apply(&rt.update(0.1));
    let renders: i64 = rt.lua().globals().get("renders").unwrap();
    assert_eq!(renders, 1);
    assert_eq!(host.nodes[&host.named("parent")].1.layout.width, Some(Length::Px(1.0)));
}

#[test]
fn a_render_error_keeps_the_last_good_tree() {
    let (rt, mut host) = mount(
        r#"
        local function Fragile()
            local n, set_n = use_state(0)
            if n > 0 then error("boom") end
            return h("text", { name = "label", on_click = function() set_n(1) end }, "fine")
        end
        return Fragile
        "#,
    );
    let label = host.named("label");
    rt.dispatch(label, "click", &());
    let ops = rt.update(0.1);
    host.apply(&ops);
    assert_eq!(ops, vec![]);
    assert_eq!(host.text(label), "fine");
    let errors = rt.take_errors();
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("boom") && errors[0].contains("Fragile"), "{}", errors[0]);
    assert!(errors[0].contains("traceback"), "has a traceback: {}", errors[0]);
}

#[test]
fn effects_run_on_dependency_change_and_clean_up_on_unmount() {
    let rt = Runtime::new().unwrap();
    rt.set_binding("show", true);
    rt.set_binding("dep", 1);
    rt.lua().globals().set("log", rt.lua().create_table().unwrap()).unwrap();
    let f = app(
        &rt,
        r#"
        local function Effectful()
            local dep = game.dep()
            use_effect(function()
                table.insert(log, "run " .. dep)
                return function() table.insert(log, "clean " .. dep) end
            end, { dep })
            return h("node", {})
        end
        local function App()
            return h("node", {}, { game.show() and h(Effectful) })
        end
        return App
        "#,
    );
    rt.mount(f);
    let log = |rt: &Runtime| -> Vec<String> {
        let t: mlua::Table = rt.lua().globals().get("log").unwrap();
        t.sequence_values::<String>().map(Result::unwrap).collect()
    };
    let mut host = Host::default();
    host.apply(&rt.update(0.0));
    assert_eq!(log(&rt), ["run 1"]);
    rt.set_binding("dep", 1);
    host.apply(&rt.update(0.1));
    assert_eq!(log(&rt), ["run 1"]);
    rt.set_binding("dep", 2);
    host.apply(&rt.update(0.2));
    assert_eq!(log(&rt), ["run 1", "clean 1", "run 2"]);
    rt.set_binding("show", false);
    host.apply(&rt.update(0.3));
    assert_eq!(log(&rt), ["run 1", "clean 1", "run 2", "clean 2"]);
    assert_eq!(rt.take_errors(), Vec::<String>::new());
}

#[test]
fn a_different_kind_at_the_same_position_replaces_the_node() {
    let (rt, mut host) = mount(
        r#"
        local function Swap()
            local first = game.items()[1] == "a"
            return h("node", { name = "box" }, { first and h("text", {}, "t") or h("image", { image = "x" }) })
        end
        return Swap
        "#,
    );
    let boxed = host.named("box");
    let before = host.children(boxed)[0];
    rt.set_binding("items", vec!["b"]);
    host.apply(&rt.update(0.1));
    let after = host.children(boxed)[0];
    assert_ne!(before, after);
    assert_eq!(host.nodes[&after].0, "image");
    assert!(!host.nodes.contains_key(&before));
}

#[test]
fn reloading_keeps_state_of_components_with_the_same_name() {
    let source = |format: &str| {
        format!(
            r#"
            local function Counter()
                local count, set_count = use_state(0)
                return h("text", {{ name = "label", on_click = function() set_count(count + 1) end }}, string.format("{format}", count))
            end
            return Counter
            "#
        )
    };
    let (rt, mut host) = mount(&source("n=%d"));
    let label = host.named("label");
    rt.dispatch(label, "click", &());
    host.apply(&rt.update(0.1));
    assert_eq!(host.text(label), "n=1");

    rt.mount(app(&rt, &source("count: %d")));
    host.apply(&rt.update(0.2));
    assert_eq!(host.text(label), "count: 1");
}

#[derive(Debug, PartialEq, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Act {
    Enqueue { producer: u64, unit: String, options: Options },
    Pause,
}

#[derive(Debug, PartialEq, Deserialize, JsonSchema)]
struct Options {
    front: bool,
}

#[test]
fn actions_carry_their_arguments_to_the_game() {
    let (rt, mut host) = mount(
        r#"
        local function B()
            return h("node", { name = "b", on_click = function() act.enqueue(3, "tank", { front = true }) end })
        end
        return B
        "#,
    );
    rt.set_actions::<Act>().unwrap();
    rt.dispatch(host.named("b"), "click", &());
    host.apply(&rt.update(0.1));
    assert_eq!(rt.take_actions::<Act>(), vec![Act::Enqueue { producer: 3, unit: "tank".into(), options: Options { front: true } }]);
}

#[test]
fn a_handler_passed_as_an_action_ignores_the_event() {
    let rt = Runtime::new().unwrap();
    rt.set_actions::<Act>().unwrap();
    rt.mount(app(&rt, r#"return function() return h("node", { name = "b", on_click = act.pause }) end"#));
    let mut host = Host::default();
    host.apply(&rt.update(0.0));
    rt.dispatch(host.named("b"), "click", &Step { step: 1 });
    assert_eq!(rt.take_actions::<Act>(), vec![Act::Pause]);
    assert_eq!(rt.take_errors(), Vec::<String>::new());
}

#[test]
fn a_malformed_action_is_a_lua_error_with_the_signature() {
    let rt = Runtime::new().unwrap();
    rt.set_actions::<Act>().unwrap();
    let call = |source: &str| rt.lua().load(source).exec().unwrap_err().to_string();
    let wrong = call(r#"act.enqueue("three", "tank", { front = true })"#);
    assert!(wrong.contains(r#"act.enqueue(producer, unit, options): invalid type: string "three""#), "{wrong}");
    let missing = call(r#"act.enqueue(3)"#);
    assert!(missing.contains("act.enqueue(producer, unit, options): missing field `unit`"), "{missing}");
    let unknown = call(r#"act.launch(1)"#);
    assert!(unknown.contains("act.launch: no such action"), "{unknown}");
    assert_eq!(rt.take_actions::<Act>(), vec![]);
}

#[derive(Serialize, PartialEq)]
struct Card {
    id: u64,
    name: String,
    building: Option<f32>,
    contents: Vec<Item>,
    kind: Kind,
}

#[derive(Serialize, PartialEq)]
struct Item {
    def: String,
}

#[derive(Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Structure,
}

#[test]
fn bindings_reach_lua_as_plain_tables() {
    let rt = Runtime::new().unwrap();
    let card = || Card {
        id: 1 << 40,
        name: "Tank".into(),
        building: None,
        contents: vec![Item { def: "a".into() }, Item { def: "b".into() }],
        kind: Kind::Structure,
    };
    rt.set_binding("card", card());
    rt.mount(app(
        &rt,
        r#"
        return function()
            local c = game.card()
            assert(c.id == 2 ^ 40, "id " .. tostring(c.id))
            assert(c.building == nil, "None is nil")
            assert(#c.contents == 2 and c.contents[2].def == "b", "sequences are arrays")
            assert(c.kind == "structure", "unit variants are strings")
            return h("text", { name = "t" }, c.name)
        end
        "#,
    ));
    let mut host = Host::default();
    host.apply(&rt.update(0.0));
    assert_eq!(rt.take_errors(), Vec::<String>::new());
    assert_eq!(host.text(host.named("t")), "Tank");
    rt.set_binding("card", Card { name: "Tank 2".into(), ..card() });
    host.apply(&rt.update(0.2));
    assert_eq!(host.text(host.named("t")), "Tank 2");
}

#[test]
fn bindings_are_read_only_in_lua() {
    let rt = Runtime::new().unwrap();
    rt.set_binding("items", vec!["a"]);
    let f = app(
        &rt,
        r#"
        local function App()
            local items = game.items()
            items[1] = "changed"
            return h("node", {})
        end
        return App
        "#,
    );
    rt.mount(f);
    rt.update(0.0);
    let errors = rt.take_errors();
    assert!(errors.iter().any(|e| e.contains("readonly")), "{errors:?}");
}

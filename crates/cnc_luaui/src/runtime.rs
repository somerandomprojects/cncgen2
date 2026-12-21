//! The component runtime: Luau components and hooks, reconciled into a tree of host nodes.
//!
//! Components are Lua functions `function(props) return h(...) end`. The runtime keeps a fiber
//! per mounted element: component fibers hold hook state, host fibers (`node`, `image`, `text`,
//! native widgets) stand for one UI node each. Rendering diffs a component's new element tree
//! against its fibers by key and type, reusing what matches, and records [`HostOp`]s for the host
//! side (Bevy) to apply. Only dirty components re-render: those whose state changed, whose
//! parent passed different props, or that read a game binding whose value changed.
//!
//! Nothing here touches Bevy, so the reconciler is tested on its own.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Table, Value};
use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::props::{self, KindProps, Props};

/// A host node; [`ROOT`] is the container the app mounts into, created by the host side.
pub type HostId = u32;
pub const ROOT: HostId = 0;

/// A change for the host side to apply, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum HostOp {
    Create {
        id: HostId,
        kind: String,
    },
    /// The node's complete visual props (sent whenever any of them changed).
    Props {
        id: HostId,
        props: Box<Props>,
    },
    /// The node's host children, in order.
    Children {
        id: HostId,
        children: Vec<HostId>,
    },
    /// Removes the node and every node below it.
    Destroy {
        id: HostId,
    },
}

/// A binding's value: anything serializable, compared to decide whether its readers re-render.
pub trait BindingValue: Any {
    fn to_lua(&self, lua: &Lua) -> mlua::Result<Value>;
    fn same(&self, other: &dyn BindingValue) -> bool;
    fn as_any(&self) -> &dyn Any;
}

impl<T: Serialize + PartialEq + 'static> BindingValue for T {
    fn to_lua(&self, lua: &Lua) -> mlua::Result<Value> {
        frozen(lua, self)
    }

    fn same(&self, other: &dyn BindingValue) -> bool {
        other.as_any().downcast_ref::<T>() == Some(self)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

type FiberId = u64;

enum Kind {
    Root,
    Host { kind: String, id: HostId },
    Component { func: Function, name: String },
}

enum Hook {
    State { value: Value, setter: Function },
    Effect { deps: Option<Vec<Value>>, cleanup: Option<Function> },
    Memo { deps: Option<Vec<Value>>, value: Value },
    Ref(Table),
}

impl Hook {
    fn kind(&self) -> &'static str {
        match self {
            Hook::State { .. } => "use_state",
            Hook::Effect { .. } => "use_effect",
            Hook::Memo { .. } => "use_memo",
            Hook::Ref(_) => "use_ref",
        }
    }
}

struct Fiber {
    kind: Kind,
    key: String,
    parent: Option<FiberId>,
    depth: u32,
    children: Vec<FiberId>,
    /// Component: the props it last rendered with.
    props: Option<Table>,
    /// Host: the props last sent.
    host_props: Props,
    handlers: HashMap<String, Function>,
    hooks: Vec<Hook>,
    /// Host: the children last sent.
    host_children: Vec<HostId>,
    /// Re-render every frame (`use_frame`).
    per_frame: bool,
}

struct Binding {
    value: Box<dyn BindingValue>,
    /// The value as a frozen Lua table, built on first read.
    lua: Option<Value>,
    readers: HashSet<FiberId>,
}

struct State {
    fibers: HashMap<FiberId, Fiber>,
    next_fiber: FiberId,
    next_host: HostId,
    hosts: HashMap<HostId, FiberId>,
    ops: Vec<HostOp>,
    /// The component rendering now and its next hook index.
    rendering: Option<(FiberId, usize)>,
    dirty: HashSet<FiberId>,
    children_dirty: HashSet<FiberId>,
    effects: Vec<(FiberId, usize, Function)>,
    bindings: HashMap<String, Binding>,
    /// Actions the UI sent, each of the type given to [`Runtime::set_actions`].
    actions: Vec<Box<dyn Any>>,
    errors: Vec<String>,
    root: FiberId,
    app: Option<Function>,
    now: f64,
    dt: f64,
    dir: Option<PathBuf>,
}

impl State {
    fn fiber(&self, id: FiberId) -> &Fiber {
        &self.fibers[&id]
    }

    fn fiber_mut(&mut self, id: FiberId) -> &mut Fiber {
        self.fibers.get_mut(&id).expect("live fiber")
    }

    /// The fiber whose host children change when `id`'s children do: itself if it's a host,
    /// else its nearest host ancestor.
    fn host_of(&self, mut id: FiberId) -> FiberId {
        loop {
            let f = self.fiber(id);
            match (&f.kind, f.parent) {
                (Kind::Root | Kind::Host { .. }, _) | (_, None) => return id,
                (_, Some(p)) => id = p,
            }
        }
    }

    fn host_children(&self, id: FiberId, out: &mut Vec<HostId>) {
        for c in &self.fiber(id).children {
            match &self.fiber(*c).kind {
                Kind::Host { id, .. } => out.push(*id),
                _ => self.host_children(*c, out),
            }
        }
    }

    fn component_name(&self, id: FiberId) -> String {
        match self.fibers.get(&id).map(|f| &f.kind) {
            Some(Kind::Component { name, .. }) => name.clone(),
            Some(Kind::Host { kind, .. }) => kind.clone(),
            _ => "root".into(),
        }
    }
}

/// An element as read back from Lua.
struct El {
    kind: ElKind,
    key: String,
    props: Table,
    children: Value,
}

enum ElKind {
    Host(String),
    Component(Function),
}

/// Name a component is matched by across hot reloads: its chunk and function name (or line).
fn component_name(f: &Function) -> String {
    let info = f.info();
    let source = info.short_src.or(info.source).unwrap_or_default();
    match info.name {
        Some(n) if !n.is_empty() => format!("{source}:{n}"),
        _ => format!("{source}:{}", info.line_defined.unwrap_or(0)),
    }
}

const PRELUDE: &str = r#"
local __binding, __load_module = ...

function h(kind, props, children)
    local t = type(kind)
    if t ~= "string" and t ~= "function" then
        error("h: kind must be a host kind name or a component function, got " .. t, 2)
    end
    props = props or {}
    if t == "function" and children ~= nil then
        props = table.clone(props)
        props.children = children
    end
    return { kind = kind, props = props, children = children, key = props.key }
end

local function handler(e)
    local trace = string.gsub(debug.traceback("", 2), "^\n", "")
    return tostring(e) .. "\ntraceback:\n" .. trace
end

function __protect(f, ...)
    return xpcall(f, handler, ...)
end

game = setmetatable({}, { __index = function(_, name)
    return function() return __binding(name) end
end })

act = setmetatable({}, { __index = function(_, name)
    error("act." .. tostring(name) .. ": no such action", 2)
end })

local modules = {}
function require(name)
    local m = modules[name]
    if m == nil then
        local chunk = __load_module(name)
        m = chunk()
        if m == nil then m = true end
        modules[name] = m
    end
    return m
end

function __clear_modules()
    table.clear(modules)
end
"#;

/// Lua component runtime; see the module docs.
pub struct Runtime {
    lua: Lua,
    state: Rc<RefCell<State>>,
    protect: Function,
}

impl Runtime {
    pub fn new() -> mlua::Result<Runtime> {
        let lua = Lua::new();
        let state = Rc::new(RefCell::new(State {
            fibers: HashMap::new(),
            next_fiber: 1,
            next_host: ROOT + 1,
            hosts: HashMap::new(),
            ops: Vec::new(),
            rendering: None,
            dirty: HashSet::new(),
            children_dirty: HashSet::new(),
            effects: Vec::new(),
            bindings: HashMap::new(),
            actions: Vec::new(),
            errors: Vec::new(),
            root: 0,
            app: None,
            now: 0.0,
            dt: 0.0,
            dir: None,
        }));
        state.borrow_mut().fibers.insert(
            0,
            Fiber {
                kind: Kind::Root,
                key: String::new(),
                parent: None,
                depth: 0,
                children: Vec::new(),
                props: None,
                host_props: Props::default(),
                handlers: HashMap::new(),
                hooks: Vec::new(),
                host_children: Vec::new(),
                per_frame: false,
            },
        );
        state.borrow_mut().hosts.insert(ROOT, 0);

        let binding = {
            let st = Rc::downgrade(&state);
            lua.create_function(move |lua, name: String| {
                let st = st.upgrade().ok_or_else(|| mlua::Error::runtime("runtime gone"))?;
                let mut s = st.borrow_mut();
                let reader = s.rendering.map(|(f, _)| f);
                let b = s.bindings.get_mut(&name).ok_or_else(|| mlua::Error::runtime(format!("game.{name}: no such binding")))?;
                if let Some(f) = reader {
                    b.readers.insert(f);
                }
                if b.lua.is_none() {
                    b.lua = Some(b.value.to_lua(lua)?);
                }
                Ok(b.lua.clone().unwrap_or(Value::Nil))
            })?
        };
        let load_module = {
            let st = Rc::downgrade(&state);
            lua.create_function(move |lua, name: String| {
                let st = st.upgrade().ok_or_else(|| mlua::Error::runtime("runtime gone"))?;
                let dir = st.borrow().dir.clone().ok_or_else(|| mlua::Error::runtime(format!("require({name:?}): no UI directory set")))?;
                // `@lib/ui` is `lib/ui.luau`: the aliases in `ui/.luaurc` name the UI's directories.
                let module = name.strip_prefix('@').unwrap_or(&name);
                let path = dir.join(format!("{module}.luau"));
                let source =
                    std::fs::read_to_string(&path).map_err(|e| mlua::Error::runtime(format!("require({name:?}): {}: {e}", path.display())))?;
                lua.load(source).set_name(format!("@ui/{module}.luau")).into_function()
            })?
        };
        lua.load(PRELUDE).set_name("=luaui").call::<()>((binding, load_module))?;
        let protect: Function = lua.globals().get("__protect")?;
        let runtime = Runtime { lua, state, protect };
        runtime.install_hooks()?;
        Ok(runtime)
    }

    pub fn lua(&self) -> &Lua {
        &self.lua
    }

    /// Backs the `loc` table: `loc.KEY` is the localised string (nil when missing) and
    /// `loc("KEY", fallback)` falls back to `fallback`, else the key.
    pub fn set_loc(&self, lookup: impl Fn(&str) -> Option<String> + 'static) -> mlua::Result<()> {
        let lookup = Rc::new(lookup);
        let index = {
            let lookup = lookup.clone();
            self.lua.create_function(move |_, (_, key): (Value, String)| Ok(lookup(&key)))?
        };
        let call =
            self.lua.create_function(move |_, (_, key, fallback): (Value, String, Option<String>)| Ok(lookup(&key).or(fallback).unwrap_or(key)))?;
        let meta = self.lua.create_table()?;
        meta.set("__index", index)?;
        meta.set("__call", call)?;
        let loc = self.lua.create_table()?;
        loc.set_metatable(Some(meta))?;
        self.lua.globals().set("loc", loc)
    }

    /// Directory `require(name)` loads `name.luau` from.
    pub fn set_dir(&self, dir: impl Into<PathBuf>) {
        self.state.borrow_mut().dir = Some(dir.into());
    }

    /// Loads module `entry` afresh (module cache cleared) and mounts the component it returns.
    /// Components keep their state when their name is unchanged. On error the mounted tree stays.
    pub fn load(&self, entry: &str) -> Result<(), String> {
        let clear: Function = self.lua.globals().get("__clear_modules").map_err(|e| e.to_string())?;
        let require: Function = self.lua.globals().get("require").map_err(|e| e.to_string())?;
        let result = (|| -> mlua::Result<(bool, Value)> {
            clear.call::<()>(())?;
            self.protect.call((require, entry))
        })();
        match result {
            Ok((true, Value::Function(app))) => {
                self.mount(app);
                Ok(())
            }
            Ok((true, other)) => Err(format!("module {entry} must return its root component function, got {}", other.type_name())),
            Ok((false, err)) => Err(lua_error_text(&err)),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Mounts `app` as the root component (or swaps it in, re-rendering everything).
    pub fn mount(&self, app: Function) {
        {
            let mut s = self.state.borrow_mut();
            s.app = Some(app);
            let all: Vec<FiberId> = s.fibers.iter().filter(|(_, f)| matches!(f.kind, Kind::Component { .. })).map(|(id, _)| *id).collect();
            s.dirty.extend(all);
        }
        self.render_root();
    }

    /// Makes `act.<variant>(fields...)` send an `A`: each variant of the internally tagged enum
    /// becomes a function taking its fields in order. A call that doesn't fit the variant is a
    /// Lua error with the function's parameters.
    pub fn set_actions<A: DeserializeOwned + JsonSchema + 'static>(&self) -> mlua::Result<()> {
        let (tag, variants) = crate::typegen::tagged_variants::<A>().map_err(mlua::Error::runtime)?;
        let act: Table = self.lua.globals().get("act")?;
        for (name, fields) in variants {
            let key = name.clone();
            let st = Rc::downgrade(&self.state);
            let tag = tag.clone();
            let f = self.lua.create_function(move |lua, args: MultiValue| {
                let t = lua.create_table()?;
                t.raw_set(tag.as_str(), name.as_str())?;
                // Extra arguments are ignored, so `on_click = act.pause` works.
                for (field, arg) in fields.iter().zip(args) {
                    t.raw_set(field.as_str(), arg)?;
                }
                // Serde loses the field path inside internally tagged enums; the signature says
                // which argument is which.
                let action = A::deserialize(mlua::serde::Deserializer::new(Value::Table(t)))
                    .map_err(|e| mlua::Error::runtime(format!("act.{name}({}): {}", fields.join(", "), props::message(&e))))?;
                if let Some(st) = st.upgrade() {
                    st.borrow_mut().actions.push(Box::new(action));
                }
                Ok(())
            })?;
            act.raw_set(key, f)?;
        }
        Ok(())
    }

    /// Publishes a binding; components that read it re-render when its value changes.
    pub fn set_binding(&self, name: &str, value: impl BindingValue) {
        self.set_binding_boxed(name, Box::new(value));
    }

    pub fn set_binding_boxed(&self, name: &str, value: Box<dyn BindingValue>) {
        let mut s = self.state.borrow_mut();
        let readers = match s.bindings.get_mut(name) {
            Some(b) if b.value.same(value.as_ref()) => return,
            Some(b) => {
                b.value = value;
                b.lua = None;
                std::mem::take(&mut b.readers)
            }
            None => {
                s.bindings.insert(name.to_owned(), Binding { value, lua: None, readers: HashSet::new() });
                return;
            }
        };
        s.dirty.extend(readers);
    }

    /// Calls `node`'s `on_<event>` handler with `payload`, if it has one; returns whether it did.
    pub fn dispatch(&self, node: HostId, event: &str, payload: &impl Serialize) -> bool {
        let handler = {
            let s = self.state.borrow();
            let Some(f) = s.hosts.get(&node).and_then(|f| s.fibers.get(f)) else { return false };
            f.handlers.get(&format!("on_{event}")).cloned()
        };
        let Some(handler) = handler else { return false };
        let arg = match frozen(&self.lua, payload) {
            Ok(v) => v,
            Err(e) => {
                self.error(format!("on_{event}: {e}"));
                return true;
            }
        };
        self.call(&format!("on_{event} handler"), &handler, arg);
        true
    }

    /// Re-renders what changed and returns the host operations to apply. `now` is in seconds.
    pub fn update(&self, now: f64) -> Vec<HostOp> {
        {
            let mut s = self.state.borrow_mut();
            s.dt = (now - s.now).max(0.0);
            s.now = now;
            let frame: Vec<FiberId> = s.fibers.iter().filter(|(_, f)| f.per_frame).map(|(id, _)| *id).collect();
            s.dirty.extend(frame);
        }
        // Effects may set state; settle a few rounds within the frame.
        for _ in 0..8 {
            let mut dirty: Vec<(u32, FiberId)> = {
                let mut s = self.state.borrow_mut();
                let s = &mut *s;
                s.dirty.retain(|id| s.fibers.contains_key(id));
                s.dirty.iter().map(|id| (s.fibers[id].depth, *id)).collect()
            };
            dirty.sort();
            for (_, id) in &dirty {
                let still = self.state.borrow().dirty.contains(id);
                if still {
                    self.render(*id);
                }
            }
            self.flush_children();
            if dirty.is_empty() && self.state.borrow().effects.is_empty() {
                break;
            }
            self.run_effects();
        }
        self.flush_children();
        std::mem::take(&mut self.state.borrow_mut().ops)
    }

    /// The actions sent since the last call, as given to [`Runtime::set_actions`].
    pub fn take_actions<A: 'static>(&self) -> Vec<A> {
        let actions = std::mem::take(&mut self.state.borrow_mut().actions);
        actions.into_iter().filter_map(|a| a.downcast::<A>().ok()).map(|a| *a).collect()
    }

    /// Errors (with tracebacks) since the last call.
    pub fn take_errors(&self) -> Vec<String> {
        std::mem::take(&mut self.state.borrow_mut().errors)
    }

    /// The `kind` and props of a host node, for inspection.
    pub fn host(&self, id: HostId) -> Option<(String, Props)> {
        let s = self.state.borrow();
        let f = s.fibers.get(s.hosts.get(&id)?)?;
        match &f.kind {
            Kind::Host { kind, .. } => Some((kind.clone(), f.host_props.clone())),
            _ => None,
        }
    }

    fn error(&self, message: String) {
        self.state.borrow_mut().errors.push(message);
    }

    /// Calls `f(arg)` protected; errors are recorded with their traceback.
    fn call(&self, what: &str, f: &Function, arg: Value) -> Option<Value> {
        match self.protect.call::<(bool, Value)>((f.clone(), arg)) {
            Ok((true, v)) => Some(v),
            Ok((false, err)) => {
                self.error(format!("{what}: {}", lua_error_text(&err)));
                None
            }
            Err(e) => {
                self.error(format!("{what}: {e}"));
                None
            }
        }
    }

    fn render_root(&self) {
        let Some(app) = self.state.borrow().app.clone() else { return };
        let element = (|| -> mlua::Result<Value> {
            let t = self.lua.create_table()?;
            t.set("kind", app)?;
            t.set("props", self.lua.create_table()?)?;
            Ok(Value::Table(t))
        })();
        match element {
            Ok(el) => {
                let root = self.state.borrow().root;
                self.reconcile(root, el);
            }
            Err(e) => self.error(e.to_string()),
        }
    }

    fn render(&self, id: FiberId) {
        let (func, props, name) = {
            let mut s = self.state.borrow_mut();
            s.dirty.remove(&id);
            let Some(f) = s.fibers.get_mut(&id) else { return };
            f.per_frame = false;
            let Kind::Component { func, name } = &f.kind else { return };
            let out = (func.clone(), f.props.clone(), name.clone());
            s.rendering = Some((id, 0));
            out
        };
        let props = props.map_or(Value::Nil, Value::Table);
        let result = self.call(&name, &func, props);
        self.state.borrow_mut().rendering = None;
        if let Some(tree) = result {
            self.reconcile(id, tree);
        }
    }

    /// Matches `tree` against `parent`'s child fibers by key and type.
    fn reconcile(&self, parent: FiberId, tree: Value) {
        let mut elements = Vec::new();
        if let Err(e) = flatten(&self.lua, tree, "", &mut elements) {
            let name = self.state.borrow().component_name(parent);
            self.error(format!("{name}: {e}"));
            return;
        }
        let mut seen = HashSet::new();
        for el in &mut elements {
            while !seen.insert(el.key.clone()) {
                let name = self.state.borrow().component_name(parent);
                self.error(format!("{name}: duplicate key {:?} among siblings", el.key));
                el.key.push('\'');
            }
        }
        let old: HashMap<String, FiberId> = {
            let s = self.state.borrow();
            s.fiber(parent).children.iter().map(|c| (s.fiber(*c).key.clone(), *c)).collect()
        };
        let mut old = old;
        let mut next = Vec::with_capacity(elements.len());
        for el in elements {
            let id = match old.remove(&el.key) {
                Some(f) if self.same_type(f, &el) => {
                    self.update_fiber(f, el);
                    f
                }
                Some(f) => {
                    self.unmount(f, true);
                    self.create(parent, el)
                }
                None => self.create(parent, el),
            };
            next.push(id);
        }
        for (_, f) in old {
            self.unmount(f, true);
        }
        let mut s = self.state.borrow_mut();
        if s.fibers.contains_key(&parent) {
            s.fiber_mut(parent).children = next;
            let host = s.host_of(parent);
            s.children_dirty.insert(host);
        }
    }

    fn same_type(&self, id: FiberId, el: &El) -> bool {
        let mut s = self.state.borrow_mut();
        let f = s.fiber_mut(id);
        match (&mut f.kind, &el.kind) {
            (Kind::Host { kind, .. }, ElKind::Host(k)) => kind == k,
            (Kind::Component { func, name }, ElKind::Component(g)) => {
                if func == g {
                    return true;
                }
                // A new closure or a reloaded module: the same component if it has the same name.
                if *name == component_name(g) {
                    *func = g.clone();
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    fn alloc(&self, parent: FiberId, key: String, kind: Kind) -> FiberId {
        let mut s = self.state.borrow_mut();
        let id = s.next_fiber;
        s.next_fiber += 1;
        let depth = s.fiber(parent).depth + 1;
        s.fibers.insert(
            id,
            Fiber {
                kind,
                key,
                parent: Some(parent),
                depth,
                children: Vec::new(),
                props: None,
                host_props: Props::default(),
                handlers: HashMap::new(),
                hooks: Vec::new(),
                host_children: Vec::new(),
                per_frame: false,
            },
        );
        id
    }

    fn create(&self, parent: FiberId, el: El) -> FiberId {
        match el.kind {
            ElKind::Host(kind) => {
                let host = {
                    let mut s = self.state.borrow_mut();
                    let h = s.next_host;
                    s.next_host += 1;
                    s.ops.push(HostOp::Create { id: h, kind: kind.clone() });
                    h
                };
                let id = self.alloc(parent, el.key, Kind::Host { kind, id: host });
                self.state.borrow_mut().hosts.insert(host, id);
                self.update_host(id, host, el.props, el.children, true);
                id
            }
            ElKind::Component(func) => {
                let name = component_name(&func);
                let id = self.alloc(parent, el.key, Kind::Component { func, name });
                self.state.borrow_mut().fiber_mut(id).props = Some(el.props);
                self.render(id);
                id
            }
        }
    }

    fn update_fiber(&self, id: FiberId, el: El) {
        let host = match &self.state.borrow().fiber(id).kind {
            Kind::Host { id, .. } => Some(*id),
            _ => None,
        };
        if let Some(host) = host {
            self.update_host(id, host, el.props, el.children, false);
            return;
        }
        let rerender = {
            let mut s = self.state.borrow_mut();
            let dirty = s.dirty.contains(&id);
            let f = s.fiber_mut(id);
            let same = f.props.as_ref().is_some_and(|old| shallow_eq(old, &el.props));
            f.props = Some(el.props);
            dirty || !same
        };
        if rerender {
            self.render(id);
        }
    }

    fn update_host(&self, id: FiberId, host: HostId, props: Table, children: Value, created: bool) {
        let kind = match &self.state.borrow().fiber(id).kind {
            Kind::Host { kind, .. } => kind.clone(),
            _ => return,
        };
        let (mut visual, handlers) = match props::from_lua(&kind, &props) {
            Ok(p) => p,
            Err(e) => {
                self.error(format!("{kind}: {e}"));
                return;
            }
        };
        // `h("text", props, "content")`: string children are the text.
        let children = match (&mut visual.kind, text_of(&children)) {
            (KindProps::Text(t), Some(text)) => {
                t.text = Some(text);
                Value::Nil
            }
            _ => children,
        };
        {
            let mut s = self.state.borrow_mut();
            let f = s.fiber_mut(id);
            f.handlers = handlers;
            if created || f.host_props != visual {
                f.host_props = visual.clone();
                s.ops.push(HostOp::Props { id: host, props: Box::new(visual) });
            }
        }
        self.reconcile(id, children);
    }

    /// Removes a fiber and its subtree; `destroy` emits [`HostOp::Destroy`] for the topmost hosts.
    fn unmount(&self, id: FiberId, destroy: bool) {
        let Some(fiber) = self.state.borrow_mut().fibers.remove(&id) else { return };
        {
            let mut s = self.state.borrow_mut();
            s.dirty.remove(&id);
            s.children_dirty.remove(&id);
            s.effects.retain(|(f, ..)| *f != id);
            for b in s.bindings.values_mut() {
                b.readers.remove(&id);
            }
        }
        let child_destroy = match &fiber.kind {
            Kind::Host { id: host, .. } => {
                let mut s = self.state.borrow_mut();
                s.hosts.remove(host);
                if destroy {
                    s.ops.push(HostOp::Destroy { id: *host });
                }
                false
            }
            _ => destroy,
        };
        for hook in &fiber.hooks {
            if let Hook::Effect { cleanup: Some(cleanup), .. } = hook {
                let name = match &fiber.kind {
                    Kind::Component { name, .. } => name.clone(),
                    _ => String::new(),
                };
                self.call(&format!("{name} effect cleanup"), cleanup, Value::Nil);
            }
        }
        for c in fiber.children {
            self.unmount(c, child_destroy);
        }
    }

    fn flush_children(&self) {
        let mut s = self.state.borrow_mut();
        let pending: Vec<FiberId> = s.children_dirty.drain().collect();
        for id in pending {
            let Some(f) = s.fibers.get(&id) else { continue };
            let host = match f.kind {
                Kind::Host { id, .. } => id,
                Kind::Root => ROOT,
                Kind::Component { .. } => continue,
            };
            let mut children = Vec::new();
            s.host_children(id, &mut children);
            if s.fiber(id).host_children != children {
                s.fiber_mut(id).host_children = children.clone();
                s.ops.push(HostOp::Children { id: host, children });
            }
        }
    }

    fn run_effects(&self) {
        let pending = std::mem::take(&mut self.state.borrow_mut().effects);
        for (id, index, effect) in pending {
            let (cleanup, name) = {
                let mut s = self.state.borrow_mut();
                let name = s.component_name(id);
                let Some(f) = s.fibers.get_mut(&id) else { continue };
                match f.hooks.get_mut(index) {
                    Some(Hook::Effect { cleanup, .. }) => (cleanup.take(), name),
                    _ => continue,
                }
            };
            if let Some(cleanup) = cleanup {
                self.call(&format!("{name} effect cleanup"), &cleanup, Value::Nil);
            }
            let result = self.call(&format!("{name} effect"), &effect, Value::Nil);
            if let Some(Value::Function(cleanup)) = result {
                let mut s = self.state.borrow_mut();
                if let Some(Hook::Effect { cleanup: slot, .. }) = s.fibers.get_mut(&id).and_then(|f| f.hooks.get_mut(index)) {
                    *slot = Some(cleanup);
                }
            }
        }
    }

    fn install_hooks(&self) -> mlua::Result<()> {
        let g = self.lua.globals();

        /// The rendering fiber and its next hook slot; the existing hook if it's of `kind`. A hook
        /// of another kind (hooks reordered, e.g. by an edit) drops that hook and every later one.
        fn slot(st: &Rc<RefCell<State>>, kind: &str) -> mlua::Result<(FiberId, usize, bool)> {
            let mut s = st.borrow_mut();
            let Some((id, index)) = s.rendering else {
                return Err(mlua::Error::runtime(format!("{kind} called outside a component render")));
            };
            s.rendering = Some((id, index + 1));
            let f = s.fiber_mut(id);
            let exists = match f.hooks.get(index) {
                Some(h) if h.kind() == kind => true,
                Some(_) => {
                    f.hooks.truncate(index);
                    false
                }
                None => false,
            };
            Ok((id, index, exists))
        }

        fn deps_of(v: Value) -> mlua::Result<Option<Vec<Value>>> {
            match v {
                Value::Nil => Ok(None),
                Value::Table(t) => Ok(Some((1..=t.raw_len()).map(|i| t.raw_get(i)).collect::<mlua::Result<_>>()?)),
                other => Err(mlua::Error::runtime(format!("hook dependencies must be an array, got {}", other.type_name()))),
            }
        }

        let st = self.state.clone();
        let weak = Rc::downgrade(&self.state);
        g.set(
            "use_state",
            self.lua.create_function(move |lua, initial: Value| {
                let (id, index, exists) = slot(&st, "use_state")?;
                if exists {
                    let s = st.borrow();
                    if let Hook::State { value, setter } = &s.fiber(id).hooks[index] {
                        return Ok((value.clone(), setter.clone()));
                    }
                }
                let value = match initial {
                    Value::Function(f) => f.call::<Value>(())?,
                    v => v,
                };
                let setter = make_setter(lua, weak.clone(), id, index)?;
                st.borrow_mut().fiber_mut(id).hooks.push(Hook::State { value: value.clone(), setter: setter.clone() });
                Ok((value, setter))
            })?,
        )?;

        let st = self.state.clone();
        g.set(
            "use_effect",
            self.lua.create_function(move |_, (effect, deps): (Function, Value)| {
                let deps = deps_of(deps)?;
                let (id, index, exists) = slot(&st, "use_effect")?;
                let mut s = st.borrow_mut();
                let run = if exists {
                    let Hook::Effect { deps: old, .. } = &mut s.fiber_mut(id).hooks[index] else { unreachable!() };
                    let changed = deps.is_none() || *old != deps;
                    *old = deps;
                    changed
                } else {
                    s.fiber_mut(id).hooks.push(Hook::Effect { deps, cleanup: None });
                    true
                };
                if run {
                    s.effects.push((id, index, effect));
                }
                Ok(())
            })?,
        )?;

        let st = self.state.clone();
        g.set(
            "use_memo",
            self.lua.create_function(move |_, (compute, deps): (Function, Value)| {
                let deps = deps_of(deps)?;
                let (id, index, exists) = slot(&st, "use_memo")?;
                if exists {
                    let s = st.borrow();
                    if let Hook::Memo { deps: old, value } = &s.fiber(id).hooks[index]
                        && deps.is_some()
                        && *old == deps
                    {
                        return Ok(value.clone());
                    }
                }
                let value = compute.call::<Value>(())?;
                let mut s = st.borrow_mut();
                let f = s.fiber_mut(id);
                let hook = Hook::Memo { deps, value: value.clone() };
                if exists {
                    f.hooks[index] = hook;
                } else {
                    f.hooks.push(hook);
                }
                Ok(value)
            })?,
        )?;

        let st = self.state.clone();
        g.set(
            "use_ref",
            self.lua.create_function(move |lua, initial: Value| {
                let (id, index, exists) = slot(&st, "use_ref")?;
                if exists {
                    let s = st.borrow();
                    if let Hook::Ref(t) = &s.fiber(id).hooks[index] {
                        return Ok(t.clone());
                    }
                }
                let t = lua.create_table()?;
                t.set("current", initial)?;
                st.borrow_mut().fiber_mut(id).hooks.push(Hook::Ref(t.clone()));
                Ok(t)
            })?,
        )?;

        let st = self.state.clone();
        g.set(
            "use_frame",
            self.lua.create_function(move |_, ()| {
                let mut s = st.borrow_mut();
                let Some((id, _)) = s.rendering else { return Err(mlua::Error::runtime("use_frame called outside a component render")) };
                s.fiber_mut(id).per_frame = true;
                Ok((s.now, s.dt))
            })?,
        )?;
        Ok(())
    }
}

fn make_setter(lua: &Lua, st: Weak<RefCell<State>>, id: FiberId, index: usize) -> mlua::Result<Function> {
    lua.create_function(move |_, next: Value| {
        let Some(st) = st.upgrade() else { return Ok(()) };
        let current = {
            let s = st.borrow();
            match s.fibers.get(&id).and_then(|f| f.hooks.get(index)) {
                Some(Hook::State { value, .. }) => value.clone(),
                // Unmounted: setting state does nothing.
                _ => return Ok(()),
            }
        };
        let next = match next {
            Value::Function(f) => f.call::<Value>(current.clone())?,
            v => v,
        };
        if next == current {
            return Ok(());
        }
        let mut s = st.borrow_mut();
        if let Some(Hook::State { value, .. }) = s.fibers.get_mut(&id).and_then(|f| f.hooks.get_mut(index)) {
            *value = next;
            s.dirty.insert(id);
        }
        Ok(())
    })
}

/// Same keys with raw-equal values.
fn shallow_eq(a: &Table, b: &Table) -> bool {
    if a == b {
        return true;
    }
    let count = |t: &Table| t.pairs::<Value, Value>().count();
    if count(a) != count(b) {
        return false;
    }
    a.pairs::<Value, Value>().all(|pair| pair.is_ok_and(|(k, v)| b.raw_get::<Value>(k).is_ok_and(|w| w == v)))
}

/// Collects the elements in `tree`: one element, nested arrays of them (holes and booleans
/// skipped, so `cond and h(...)` works), or strings and numbers (text). Unkeyed elements are
/// keyed by position.
fn flatten(lua: &Lua, tree: Value, prefix: &str, out: &mut Vec<El>) -> mlua::Result<()> {
    match tree {
        Value::Nil | Value::Boolean(_) => Ok(()),
        Value::String(_) | Value::Integer(_) | Value::Number(_) => {
            let props = lua.create_table()?;
            props.set("text", text_of(&tree))?;
            out.push(El { kind: ElKind::Host("text".into()), key: format!("#{prefix}"), props, children: Value::Nil });
            Ok(())
        }
        Value::Table(t) => {
            let kind: Value = t.raw_get("kind")?;
            if !kind.is_nil() {
                let kind = match kind {
                    Value::String(s) => ElKind::Host(s.to_str()?.to_owned()),
                    Value::Function(f) => ElKind::Component(f),
                    other => return Err(mlua::Error::runtime(format!("element kind can't be a {}", other.type_name()))),
                };
                let key = match t.raw_get::<Value>("key")? {
                    Value::Nil => format!("#{prefix}"),
                    Value::String(s) => format!("k:{}", s.to_string_lossy()),
                    Value::Integer(i) => format!("k:{i}"),
                    Value::Number(n) => format!("k:{n}"),
                    other => return Err(mlua::Error::runtime(format!("key can't be a {}", other.type_name()))),
                };
                let props = match t.raw_get::<Value>("props")? {
                    Value::Table(p) => p,
                    _ => lua.create_table()?,
                };
                out.push(El { kind, key, props, children: t.raw_get("children")? });
                return Ok(());
            }
            let mut indices: Vec<i64> = t
                .pairs::<Value, Value>()
                .filter_map(|p| match p {
                    Ok((Value::Integer(i), _)) => Some(i),
                    _ => None,
                })
                .collect();
            indices.sort_unstable();
            for i in indices {
                let child: Value = t.raw_get(i)?;
                let prefix = if prefix.is_empty() { i.to_string() } else { format!("{prefix}.{i}") };
                flatten(lua, child, &prefix, out)?;
            }
            Ok(())
        }
        Value::Function(_) => Err(mlua::Error::runtime("a function isn't an element; did you mean h(Component)?")),
        other => Err(mlua::Error::runtime(format!("a {} isn't an element", other.type_name()))),
    }
}

/// Error text from a protected call: the message and traceback.
fn lua_error_text(err: &Value) -> String {
    match err {
        Value::String(s) => s.to_string_lossy(),
        Value::Error(e) => e.to_string(),
        other => other.to_string().unwrap_or_else(|_| format!("<{}>", other.type_name())),
    }
}

/// Text of a string or number child.
fn text_of(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.to_string_lossy()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// A frozen (read-only) Lua copy of `value`: `None` is nil, sequences are 1-based arrays.
pub fn frozen<T: Serialize + ?Sized>(lua: &Lua, value: &T) -> mlua::Result<Value> {
    let options = mlua::serde::SerializeOptions::new().serialize_none_to_null(false).serialize_unit_to_null(false).set_array_metatable(false);
    let v = lua.to_value_with(value, options)?;
    freeze(&v)?;
    Ok(v)
}

fn freeze(v: &Value) -> mlua::Result<()> {
    if let Value::Table(t) = v {
        for pair in t.pairs::<Value, Value>() {
            freeze(&pair?.1)?;
        }
        t.set_readonly(true);
    }
    Ok(())
}

//! A playing client's ClickDetectors: what the mouse over a part with a ClickDetector fires on the client. A host with a mouse
//! calls [`pointer`] as the mouse moves and [`button`] as a button goes down or up (r-interface's input layer), after it
//! wrote the mouse's location into its record (world/mouse.rs).
//!
//! Measured in a 0.747 client with core scripts on a frame clock, input through VirtualInputManager (r-interface's play
//! scenario "World input/click detector", data/studio/play/world-input/click-detector.json, two takes alike; a wall 30 studs
//! from the character, MaxActivationDistance 100): a move onto the wall fires its detector's MouseHoverEnter on the client, and
//! a left press and release on it fires MouseClick there, after the legacy Mouse's Button1Down (where it falls against
//! Button1Up and UserInputService's InputEnded was not measured). In that recording the server's MouseClick had not fired 12
//! frames after the release, so nothing is forwarded to a loopback client's server. That is what input injected through
//! VirtualInputManager showed, not a rule of Roblox's: a real client's clicks do reach the server's MouseClick, so this wants a
//! longer server-side measurement (raised in the change's issue).
//!
//! The rest follows Roblox's documentation, not measured:
//! - **Which detector.** The mouse's ray meets its nearest part as the PlayerMouse's `Target` does, TargetFilter aside
//!   ([`super::mouse::pointed_part`]); the detector is the first ClickDetector among the children of that part, else of its
//!   nearest ancestor below the Workspace that holds one (a Model's detector serves all its parts). None when a move went to
//!   the GUI (the host's `free` false).
//! - **Reach.** The local player's character's root part (Humanoid.RootPart) within the detector's MaxActivationDistance of
//!   the point the ray hits; no detector without a character.
//! - **Hover.** When the detector under the mouse changes: MouseHoverLeave on the one it left, then MouseHoverEnter on the
//!   new one, each with the local player. It follows where the mouse is: a move, the mouse leaving the window, or a free press
//!   or release (which looks again under the still mouse). A press or release the host processed leaves the hover as it was.
//! - **Click.** A left button pressed and released on the same detector fires its MouseClick with the local player, the right
//!   button its RightMouseClick. A processed press or release cancels that button's press: no click.
//!
//! Not covered: the hover is tested at the host's moves, free presses and releases only, not again each frame as the camera,
//! a part or the character moves under a still mouse; touches; the detector's CursorIcon; DragDetectors (a ClickDetector's
//! subclass: only ClickDetectors count); a client with a Tool equipped (on Roblox its detectors do not fire then).
//!
//! Cost: a ray cast at each move and press while a ClickDetector exists (the live count the dom keeps), nothing otherwise.

use glam::Vec3;

use crate::{ClassId, Engine, InstanceId, NameId, instance as core, value::Value};

/// The detector the mouse is over and the ones its buttons went down on (State's `click_detectors`)
#[derive(Default)]
pub struct Pointer {
    names: Option<Names>,
    /// The detector the mouse is over
    hovered: Option<InstanceId>,
    /// The detector the left (0) and the right (1) button went down on
    pressed: [Option<InstanceId>; 2],
}

/// The ids the rules read, interned once
#[derive(Clone, Copy)]
struct Names {
    detector: ClassId,
    humanoid: ClassId,
    character: NameId,
    cframe: NameId,
    reach: NameId,
    hover_enter: NameId,
    hover_leave: NameId,
    click: NameId,
    right_click: NameId,
}

fn names(engine: &Engine) -> Option<Names> {
    if let Some(names) = engine.state.borrow().click_detectors.names {
        return Some(names);
    }
    let r = &engine.reflection;
    let names = Names {
        detector: r.class_id("ClickDetector")?,
        humanoid: r.class_id("Humanoid")?,
        character: r.name_id("Character")?,
        cframe: r.name_id("CFrame")?,
        reach: r.name_id("MaxActivationDistance")?,
        hover_enter: r.name_id("MouseHoverEnter")?,
        hover_leave: r.name_id("MouseHoverLeave")?,
        click: r.name_id("MouseClick")?,
        right_click: r.name_id("RightMouseClick")?,
    };
    engine.state.borrow_mut().click_detectors.names = Some(names);
    Some(names)
}

/// The ClickDetector the mouse points at, within the local character's reach (module documentation)
fn under(engine: &Engine, names: &Names) -> Option<InstanceId> {
    let player = engine.state.borrow().collection.departures.local()?;
    let (part, hit) = super::mouse::pointed_part(engine)?;
    let state = engine.state.borrow();
    let workspace = engine.world().workspace;
    let mut holder = part;
    let detector = loop {
        if let Some(detector) = state.dom.find_child_of_class(holder, names.detector) {
            break detector;
        }
        holder = state.dom.at(holder).parent.filter(|&parent| parent != workspace)?;
    };
    let Some(Value::Instance(character)) = state.dom.raw_get(player, names.character) else { return None };
    state.dom.get(*character)?;
    let humanoid = state.dom.find_child_of_class(*character, names.humanoid)?;
    let root = super::humanoid::root_part(&state, &engine.reflection, humanoid)?;
    let from = super::frame::affine_of(state.dom.raw_get(root, names.cframe)).translation;
    let reach = state.dom.number(detector, names.reach)?;
    (f64::from(Vec3::from(from).distance(hit)) <= reach).then_some(detector)
}

/// The mouse moved (or a press tests where it is): the detector under it now, `free` the input no GUI took, fires the hover's
/// events when it changed (module documentation). A host calls it with no engine borrow held.
pub fn pointer(engine: &Engine, free: bool) {
    let Some(names) = names(engine) else { return };
    let none = {
        let mut state = engine.state.borrow_mut();
        state.dom.count_of_class(names.detector) == 0 && state.click_detectors.hovered.is_none()
    };
    if none {
        return;
    }
    let now = if free { under(engine, &names) } else { None };
    let mut state = engine.state.borrow_mut();
    let before = std::mem::replace(&mut state.click_detectors.hovered, now);
    let Some(player) = state.collection.departures.local().filter(|_| before != now) else { return };
    if let Some(left) = before.filter(|&left| state.dom.get(left).is_some()) {
        core::fire_event(&mut state, left, names.hover_leave, vec![Value::Instance(player)]);
    }
    if let Some(entered) = now {
        core::fire_event(&mut state, entered, names.hover_enter, vec![Value::Instance(player)]);
    }
}

/// Mouse button `button` (1 the left, 2 the right) went down or up where the mouse is, `free` the input the host did not
/// process: a free release on the detector its free press went down on fires MouseClick (the left) or RightMouseClick (the
/// right) with the local player. A processed press or release only cancels that button's press; the hover stays as it is, as
/// the mouse did not move. A host calls it with no engine borrow held, after the press's or release's legacy Mouse event.
pub fn button(engine: &Engine, button: u8, down: bool, free: bool) {
    let slot = match button {
        1 => 0,
        2 => 1,
        _ => return,
    };
    if !free {
        engine.state.borrow_mut().click_detectors.pressed[slot] = None;
        return;
    }
    pointer(engine, true);
    let Some(names) = engine.state.borrow().click_detectors.names else { return };
    let mut state = engine.state.borrow_mut();
    let hovered = state.click_detectors.hovered;
    if down {
        state.click_detectors.pressed[slot] = hovered;
        return;
    }
    let pressed = state.click_detectors.pressed[slot].take();
    let Some(player) = state.collection.departures.local() else { return };
    if let Some(detector) = hovered.filter(|&detector| pressed == Some(detector)) {
        core::fire_event(&mut state, detector, if slot == 0 { names.click } else { names.right_click }, vec![Value::Instance(player)]);
    }
}

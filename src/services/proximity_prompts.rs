//! ProximityPromptService on a playing client: which ProximityPrompts are shown, and what a prompt's key, InputHoldBegin and
//! InputHoldEnd do. The core finds the shown prompts each frame ([`step`]); a host that replays device input (a Layer) hands each
//! key press and release to [`deliver`].
//!
//! Measured in a 0.747 client running its core scripts (r-interface's play scenario "World input/proximity prompt", two
//! sessions alike: a prompt with HoldDuration 0, MaxActivationDistance 10 and RequiresLineOfSight false on a part 6.4 studs from
//! the character after its server's PivotTo, then E pressed and released): ProximityPromptService.PromptShown fires for it within
//! the 37 frames after the move and PromptTriggered once E goes down, on the client; the server's Triggered did not fire within
//! the 20 frames after the press. The rest follows Roblox's documentation of ProximityPrompt, ProximityPromptService and
//! ProximityPromptExclusivity, not measured:
//!
//! - **Shown** ([`step`], each frame after the Heartbeat handlers): an Enabled prompt in the Workspace whose parent is a BasePart
//!   (its position), an Attachment (its WorldPosition) or a Model (its pivot), within MaxActivationDistance of the local
//!   character's PrimaryPart, and, with RequiresLineOfSight, with no part between the CurrentCamera and that position but the
//!   local character's and the prompt's own (the part it is in, or a Model's parts), while ProximityPromptService.Enabled.
//!   Which parts block the line is not measured: those a default Raycast sees (CanQuery, and CanCollide as the index reads
//!   them), whatever their Transparency. Of those, the nearest first: an AlwaysShow prompt is shown; a OneGlobally one when no
//!   other is yet (AlwaysShow ones aside), and then no other; a OnePerButton one when no other of its key is; up to the
//!   service's MaxPromptsVisible. A prompt that left the Workspace (destroyed too) is no longer shown. A prompt that came to
//!   be shown fires PromptShown(inputType) and the service's PromptShown(prompt, inputType), after the frame's PromptHidden; one
//!   that no longer is fires PromptHidden and the service's PromptHidden(prompt), and its hold ends. The inputType is the
//!   device's (UserInputService.PreferredInput): Keyboard on a desktop, Gamepad, Touch.
//! - **Held** ([`deliver`], InputHoldBegin): a press of a shown prompt's KeyboardKeyCode (a keyboard's) or GamepadKeyCode (a
//!   gamepad's), or InputHoldBegin on a shown prompt, holds it: with HoldDuration 0 it fires Triggered(player) and the service's
//!   PromptTriggered(prompt, player) at once; with a HoldDuration, PromptButtonHoldBegan(player) and the service's
//!   PromptButtonHoldBegan(prompt, player), then the Triggered pair at the first frame that long after. The release (the key's,
//!   InputHoldEnd) fires PromptButtonHoldEnded for a hold that began so, and TriggerEnded and the service's PromptTriggerEnded once
//!   it triggered. The player is the local one. Each prompt event comes before the service's. InputHoldBegin on a prompt that
//!   is not shown does nothing (not measured).
//! - The server: nothing is sent to a loopback client's server. In the recording its Triggered did not fire within the 20
//!   frames after the press; whether a real server hears it later (Roblox's documentation says Triggered fires there too) is
//!   not measured, so it is not emulated rather than ruled out. Not emulated either: the default prompt GUI (a core script's,
//!   with ClickablePrompt's click and a touch's tap; a prompt shown with Style Default reports `ProximityPrompt.Style` as
//!   missing), IndicatorShown and IndicatorHidden.

use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
};

use glam::Vec3;

use super::{Behaviors, method};
use crate::{
    ClassId, Engine, InstanceId, K, NameId, RunContext, State,
    instance as core,
    lua::none,
    reflection::EnumItemId,
    scheduler::Phase,
    value::Value,
    world::{self, frame, query},
};

struct Names {
    prompt: ClassId,
    service: ClassId,
    base_part: ClassId,
    attachment: ClassId,
    model: ClassId,
    enabled: NameId,
    max_distance: NameId,
    line_of_sight: NameId,
    exclusivity: NameId,
    keyboard_key: NameId,
    gamepad_key: NameId,
    hold_duration: NameId,
    max_visible: NameId,
    character: NameId,
    primary_part: NameId,
    cframe: NameId,
    user_input_type: NameId,
    key_code: NameId,
    user_input_state: NameId,
    keyboard: EnumItemId,
    gamepads: Vec<EnumItemId>,
    begin: EnumItemId,
    end: EnumItemId,
    always_show: EnumItemId,
    one_globally: EnumItemId,
    style: NameId,
    style_custom: EnumItemId,
    /// The ProximityPromptInputType of the device's PreferredInput
    input_type: EnumItemId,
    /// Whether a prompt's key is its GamepadKeyCode (a gamepad device) rather than its KeyboardKeyCode
    gamepad_device: bool,
    shown: NameId,
    hidden: NameId,
    triggered: NameId,
    trigger_ended: NameId,
    hold_began: NameId,
    hold_ended: NameId,
    service_triggered: NameId,
    service_trigger_ended: NameId,
}

/// A prompt held down: by a key (`key`) or by InputHoldBegin (None)
struct Hold {
    prompt: InstanceId,
    key: Option<EnumItemId>,
    since: f64,
    /// PromptButtonHoldBegan fired (a HoldDuration above 0)
    began: bool,
    triggered: bool,
}

#[derive(Default)]
struct Prompts {
    names: OnceCell<Option<Rc<Names>>>,
    /// The prompts shown, in the order they came to be
    shown: RefCell<Vec<InstanceId>>,
    holds: RefCell<Vec<Hold>>,
    /// The frame's prompts in range (distance, prompt, whether it needs a line of sight) and those to show: kept, so a frame
    /// allocates nothing
    near: RefCell<Vec<(f32, InstanceId, bool)>>,
    next: RefCell<Vec<InstanceId>>,
}

#[derive(Default)]
struct PromptsExt(Rc<Prompts>);

impl crate::Extension for PromptsExt {}

fn extension(engine: &Engine) -> &Rc<Prompts> {
    &engine.extension_or_insert_with(PromptsExt::default).0
}

fn names(engine: &Engine) -> Option<Rc<Names>> {
    extension(engine)
        .names
        .get_or_init(|| {
            let r = &engine.reflection;
            let n = |name: &str| r.name_id(name);
            let input_type = match engine.profile().device.preferred_input() {
                Some("Touch") => "Touch",
                Some("Gamepad") => "Gamepad",
                _ => "Keyboard",
            };
            Some(Rc::new(Names {
                prompt: r.class_id("ProximityPrompt")?,
                service: r.class_id("ProximityPromptService")?,
                base_part: r.class_id("BasePart")?,
                attachment: r.class_id("Attachment")?,
                model: r.class_id("Model")?,
                enabled: n("Enabled")?,
                max_distance: n("MaxActivationDistance")?,
                line_of_sight: n("RequiresLineOfSight")?,
                exclusivity: n("Exclusivity")?,
                keyboard_key: n("KeyboardKeyCode")?,
                gamepad_key: n("GamepadKeyCode")?,
                hold_duration: n("HoldDuration")?,
                max_visible: n("MaxPromptsVisible")?,
                character: n("Character")?,
                primary_part: n("PrimaryPart")?,
                cframe: world::cframe_name(engine),
                user_input_type: n("UserInputType")?,
                key_code: n("KeyCode")?,
                user_input_state: n("UserInputState")?,
                keyboard: r.enum_item("UserInputType", "Keyboard")?,
                gamepads: (1..=8).filter_map(|pad| r.enum_item("UserInputType", &format!("Gamepad{pad}"))).collect(),
                begin: r.enum_item("UserInputState", "Begin")?,
                end: r.enum_item("UserInputState", "End")?,
                always_show: r.enum_item("ProximityPromptExclusivity", "AlwaysShow")?,
                one_globally: r.enum_item("ProximityPromptExclusivity", "OneGlobally")?,
                style: n("Style")?,
                style_custom: r.enum_item("ProximityPromptStyle", "Custom")?,
                input_type: r.enum_item("ProximityPromptInputType", input_type)?,
                gamepad_device: input_type == "Gamepad",
                shown: n("PromptShown")?,
                hidden: n("PromptHidden")?,
                triggered: n("Triggered")?,
                trigger_ended: n("TriggerEnded")?,
                hold_began: n("PromptButtonHoldBegan")?,
                hold_ended: n("PromptButtonHoldEnded")?,
                service_triggered: n("PromptTriggered")?,
                service_trigger_ended: n("PromptTriggerEnded")?,
            }))
        })
        .clone()
}

/// On a playing client: the frame's step, InputHoldBegin and InputHoldEnd, and a freed prompt forgotten
pub fn install(engine: &Rc<Engine>, behaviors: &mut Behaviors) {
    if engine.options.run_context != RunContext::Client || engine.options.edit_mode() {
        return;
    }
    let Some(n) = names(engine) else { return };
    if let Some(begin) = engine.reflection.name_id("InputHoldBegin") {
        behaviors.add_method(n.prompt, begin, method(|_, engine, id, _| {
            let names = names(engine).expect("installed");
            let prompts = extension(engine);
            if prompts.shown.borrow().contains(&id) {
                press(&mut engine.state.borrow_mut(), &names, prompts, id, None);
            }
            Ok(none())
        }));
    }
    if let Some(end) = engine.reflection.name_id("InputHoldEnd") {
        behaviors.add_method(n.prompt, end, method(|_, engine, id, _| {
            let names = names(engine).expect("installed");
            release(&mut engine.state.borrow_mut(), &names, extension(engine), |hold| hold.prompt == id && hold.key.is_none());
            Ok(none())
        }));
    }
    {
        let mut state = engine.state.borrow_mut();
        // (live count of ProximityPrompts, so a frame without any skips the step)
        state.dom.count_of_class(n.prompt);
        state.sched.add_hook(Phase::Heartbeat, Rc::new(|_, engine, _| {
            step(engine);
            Ok(())
        }));
    }
    let freed = extension(engine).clone();
    engine.hooks.borrow_mut().instance_freed.push(Box::new(move |_, id| {
        if !freed.shown.borrow().is_empty() {
            freed.shown.borrow_mut().retain(|&prompt| prompt != id);
        }
        if !freed.holds.borrow().is_empty() {
            freed.holds.borrow_mut().retain(|hold| hold.prompt != id);
        }
    }));
}

/// A key's press or release (an InputObject with its state, a keyboard's or a gamepad's) that no GUI took, for the shown prompts:
/// a press holds each shown prompt whose key it is, a release lets go of what it held (the module's "Held"). Whether a prompt
/// took it: r-interface's host does not act on it, as whether a client's prompt makes its key gameProcessed is not measured (the
/// input's other events go on as they were); it is there for a host that measures it, and for the tests. A host calls it with
/// no engine borrow held.
pub fn deliver(engine: &Engine, input: InstanceId) -> bool {
    let prompts = extension(engine);
    if prompts.shown.borrow().is_empty() && prompts.holds.borrow().is_empty() {
        return false;
    }
    let Some(names) = names(engine) else { return false };
    let mut state = engine.state.borrow_mut();
    let item = |name| state.dom.raw_get(input, name).and_then(Value::as_enum);
    let (Some(kind), Some(key), Some(at)) = (item(names.user_input_type), item(names.key_code), item(names.user_input_state)) else { return false };
    if at == names.end {
        return release(&mut state, &names, prompts, |hold| hold.key == Some(key));
    }
    let own = if kind == names.keyboard {
        names.keyboard_key
    } else if names.gamepads.contains(&kind) {
        names.gamepad_key
    } else {
        return false;
    };
    if at != names.begin {
        return false;
    }
    let mut took = false;
    let mut index = 0;
    loop {
        let Some(prompt) = prompts.shown.borrow().get(index).copied() else { return took };
        index += 1;
        if state.dom.raw_get(prompt, own).and_then(Value::as_enum) == Some(key) {
            took |= press(&mut state, &names, prompts, prompt, Some(key));
        }
    }
}

/// The local player, as an event's argument
fn player(state: &State) -> Value {
    state.collection.departures.local().map_or(Value::Nil, Value::Instance)
}

/// Fires a prompt's event `own` with `args`, then the service's `of_service` with the prompt and `args`
fn fire(state: &mut State, names: &Names, prompt: InstanceId, (own, of_service): (NameId, NameId), args: &[Value]) {
    core::fire_event(state, prompt, own, args.to_vec());
    let service = state.collection.game.and_then(|game| state.dom.find_child_of_class(game, names.service));
    if let Some(service) = service {
        let mut all = Vec::with_capacity(args.len() + 1);
        all.push(Value::Instance(prompt));
        all.extend_from_slice(args);
        core::fire_event(state, service, of_service, all);
    }
}

/// `prompt` held down by `key` (None: InputHoldBegin), unless it is already: whether it was not
fn press(state: &mut State, names: &Names, prompts: &Prompts, prompt: InstanceId, key: Option<EnumItemId>) -> bool {
    if prompts.holds.borrow().iter().any(|hold| hold.prompt == prompt) {
        return false;
    }
    let began = state.dom.number(prompt, names.hold_duration).is_some_and(|duration| duration > 0.0);
    prompts.holds.borrow_mut().push(Hold { prompt, key, since: state.sched.now, began, triggered: !began });
    let player = [player(state)];
    if began {
        fire(state, names, prompt, (names.hold_began, names.hold_began), &player);
    } else {
        fire(state, names, prompt, (names.triggered, names.service_triggered), &player);
    }
    true
}

/// Lets go of the holds `which` picks, with their events: whether there was one
fn release(state: &mut State, names: &Names, prompts: &Prompts, which: impl Fn(&Hold) -> bool) -> bool {
    let mut any = false;
    loop {
        let found = {
            let mut holds = prompts.holds.borrow_mut();
            holds.iter().position(&which).map(|index| holds.remove(index))
        };
        let Some(hold) = found else { return any };
        any = true;
        let player = [player(state)];
        if hold.began {
            fire(state, names, hold.prompt, (names.hold_ended, names.hold_ended), &player);
        }
        if hold.triggered {
            fire(state, names, hold.prompt, (names.trigger_ended, names.service_trigger_ended), &player);
        }
    }
}

/// The frame's step (the module's "Shown", and a hold triggering after its HoldDuration)
fn step(engine: &Engine) {
    let prompts = extension(engine);
    let Some(names) = names(engine) else { return };
    if engine.state.borrow().dom.tracked_count(names.prompt) == 0 && prompts.shown.borrow().is_empty() {
        return;
    }
    let eye = in_range(engine, &names, prompts);
    if let Some(eye) = eye {
        prompts.near.borrow_mut().retain(|&(_, prompt, sight)| !sight || !blocked(engine, &names, prompt, eye));
    }
    let mut state = engine.state.borrow_mut();
    let mut next = prompts.next.borrow_mut();
    next.clear();
    choose(&state, &names, &prompts.near.borrow(), &mut next);
    let mut index = 0;
    loop {
        let Some(prompt) = prompts.shown.borrow().get(index).copied() else { break };
        if next.contains(&prompt) {
            index += 1;
            continue;
        }
        prompts.shown.borrow_mut().remove(index);
        release(&mut state, &names, prompts, |hold| hold.prompt == prompt);
        fire(&mut state, &names, prompt, (names.hidden, names.hidden), &[]);
    }
    for &prompt in next.iter() {
        if !prompts.shown.borrow().contains(&prompt) {
            prompts.shown.borrow_mut().push(prompt);
            if state.dom.raw_get(prompt, names.style).and_then(Value::as_enum) != Some(names.style_custom) {
                // (a client's core script draws the Default GUI, and its click and a touch's tap hold the prompt: none of that is
                // emulated)
                engine.missing_unprompted_in(&mut state, "ProximityPrompt", "Style (the Default prompt GUI)");
            }
            fire(&mut state, &names, prompt, (names.shown, names.shown), &[Value::EnumItem(names.input_type)]);
        }
    }
    let now = state.sched.now;
    let mut index = 0;
    loop {
        let Some((prompt, since, triggered)) = prompts.holds.borrow().get(index).map(|hold| (hold.prompt, hold.since, hold.triggered)) else { break };
        index += 1;
        let duration = state.dom.number(prompt, names.hold_duration).unwrap_or(0.0);
        if !triggered && now - since >= duration {
            prompts.holds.borrow_mut()[index - 1].triggered = true;
            let who = player(&state);
            fire(&mut state, &names, prompt, (names.triggered, names.service_triggered), &[who]);
        }
    }
}

/// The frame's prompts within reach of the local character, nearest first, into `prompts.near`; where the CurrentCamera is when
/// one of them needs a line of sight
fn in_range(engine: &Engine, names: &Names, prompts: &Prompts) -> Option<Vec3> {
    let mut near = prompts.near.borrow_mut();
    near.clear();
    let state = engine.state.borrow();
    let game = state.collection.game?;
    let service = state.dom.find_child_of_class(game, names.service);
    if service.is_some_and(|service| state.dom.boolean(service, names.enabled) == Some(false)) {
        return None;
    }
    let player = state.collection.departures.local()?;
    let Some(Value::Instance(character)) = state.dom.raw_get(player, names.character) else { return None };
    let Some(Value::Instance(root)) = state.dom.get(*character).and_then(|_| state.dom.raw_get(*character, names.primary_part)) else { return None };
    let from = Vec3::from(frame::affine_of(state.dom.raw_get(*root, names.cframe)).translation);
    let workspace = engine.world().workspace;
    let mut sight = false;
    for &slot in state.dom.tracked_slots(names.prompt)? {
        let Some(prompt) = state.dom.id_at_slot(slot) else { continue };
        if state.dom.boolean(prompt, names.enabled) == Some(false) || !state.dom.is_descendant_of(prompt, workspace) {
            continue;
        }
        let Some(at) = position(&state, engine, names, prompt) else { continue };
        let distance = at.distance(from);
        let reach = state.dom.number(prompt, names.max_distance).unwrap_or(10.0) as f32;
        // (a NaN distance or reach is out of reach)
        if !matches!(distance.partial_cmp(&reach), Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)) {
            continue;
        }
        let needs = state.dom.boolean(prompt, names.line_of_sight) != Some(false);
        sight |= needs;
        near.push((distance, prompt, needs));
    }
    // (equal distances keep the slot order)
    near.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.index.cmp(&b.1.index)));
    if !sight {
        return None;
    }
    let camera = match state.dom.raw_get(workspace, K::CurrentCamera as NameId) {
        Some(Value::Instance(camera)) => *camera,
        _ => engine.world().camera,
    };
    Some(Vec3::from(frame::affine_of(state.dom.raw_get(camera, names.cframe)).translation))
}

/// Where a prompt is: its parent part's position, its parent Attachment's WorldPosition or its parent Model's pivot
fn position(state: &State, engine: &Engine, names: &Names, prompt: InstanceId) -> Option<Vec3> {
    let parent = state.dom.parent_of(prompt)?;
    let class = engine.reflection.class(state.dom.at(parent).class);
    let frame = if class.is_a(names.base_part) || class.is_a(names.attachment) {
        world::world_cframe(state, engine, parent)
    } else if class.is_a(names.model) {
        world::model_pivot(state, engine, parent)
    } else {
        return None;
    };
    Some(Vec3::from(frame.translation))
}

/// Whether a part stands between `eye` and the prompt: any a default Raycast sees but the local character's and the prompt's
/// own (not measured: which parts a client's line of sight ignores, Transparency included)
fn blocked(engine: &Engine, names: &Names, prompt: InstanceId, eye: Vec3) -> bool {
    let (at, parent, character) = {
        let state = engine.state.borrow();
        let character = state.collection.departures.local().and_then(|player| match state.dom.raw_get(player, names.character) {
            Some(Value::Instance(character)) => Some(*character),
            _ => None,
        });
        (position(&state, engine, names, prompt), state.dom.parent_of(prompt), character)
    };
    let (Some(at), Some(parent), Some(world)) = (at, parent, query::refresh(engine)) else { return false };
    let reach = at - eye;
    if !eye.is_finite() || !reach.is_finite() {
        return false;
    }
    query::walk_ray(engine, world, eye, reach, |parts, _| {
        let state = engine.state.borrow();
        parts.iter().any(|(part, entry, _)| {
            let own = state.dom.is_descendant_of(prompt, *part) || state.dom.is_descendant_of(*part, parent) || character.is_some_and(|character| state.dom.is_descendant_of(*part, character));
            entry.can_query && !own && query::ray_solid(&entry.solid, eye, reach, 0.0).is_some_and(|(t, _)| t < 1.0)
        })
    })
}

/// Which of the prompts in range (nearest first) are shown, by their Exclusivity and the service's MaxPromptsVisible
fn choose(state: &State, names: &Names, near: &[(f32, InstanceId, bool)], next: &mut Vec<InstanceId>) {
    let service = state.collection.game.and_then(|game| state.dom.find_child_of_class(game, names.service));
    let limit = service.and_then(|service| state.dom.number(service, names.max_visible)).unwrap_or(16.0).max(0.0) as usize;
    let exclusivity = |prompt| state.dom.raw_get(prompt, names.exclusivity).and_then(Value::as_enum);
    let key_name = if names.gamepad_device { names.gamepad_key } else { names.keyboard_key };
    let key = |prompt| state.dom.raw_get(prompt, key_name).and_then(Value::as_enum);
    let mut global = false;
    for &(_, prompt, _) in near {
        if next.len() >= limit {
            break;
        }
        let kind = exclusivity(prompt);
        if kind == Some(names.always_show) {
            next.push(prompt);
            continue;
        }
        if global {
            continue;
        }
        let others = || next.iter().filter(|&&other| exclusivity(other) != Some(names.always_show));
        if kind == Some(names.one_globally) {
            if others().next().is_none() {
                next.push(prompt);
                global = true;
            }
        } else if others().all(|&other| key(other) != key(prompt)) {
            next.push(prompt);
        }
    }
}

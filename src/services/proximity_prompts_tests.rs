//! ProximityPromptService (proximity_prompts.rs) on a playing client: the prompts a frame shows and hides, and what a key and
//! InputHoldBegin / InputHoldEnd do to them.

use std::rc::Rc;

use mlua::prelude::*;

use super::proximity_prompts;
use crate::{
    Engine, Options,
    lua::{self as engine_lua, globals::CallOutcome},
    scheduler,
    value::Value,
};

struct Run {
    lua: Lua,
    engine: Rc<Engine>,
}

impl Run {
    fn new() -> Run {
        let engine = Engine::new(Options { mode: "play".into(), ..Options::default() }).expect("engine");
        let lua = Lua::new();
        engine_lua::start(&lua, &engine).expect("start");
        let run = Run { lua, engine };
        run.script(SCENE, 0.1);
        run.take();
        run
    }

    /// Runs `source` as a script, then the frames of `seconds`
    fn script(&self, source: &str, seconds: f64) {
        let script = {
            let mut state = self.engine.state.borrow_mut();
            let class = self.engine.reflection.class_id("ModuleScript").unwrap();
            crate::instance::create_named(&mut state, &self.engine.reflection, class, "Test")
        };
        let env = engine_lua::modules::environment(&self.lua, &self.engine, script).expect("environment");
        let function = self.lua.load(source).set_name("=Test").set_environment(env).into_function().expect("compile");
        let call = engine_lua::globals::call(&self.lua, &self.engine, function, LuaMultiValue::new()).expect("call");
        if let CallOutcome::Failed(message, _) = call.outcome().unwrap() {
            panic!("test script failed: {message}");
        }
        let now = self.engine.state.borrow().sched.now;
        scheduler::run_until(&self.lua, &self.engine, now + seconds).unwrap();
        if let Err(message) = call.finish(&self.lua, &self.engine) {
            panic!("test script failed: {message}");
        }
    }

    /// A keyboard's `key` going down (`Begin`) or up (`End`), handed to the prompts: whether one took it, and what the next frame
    /// logged
    fn key(&self, key: &str, at: &str) -> (bool, Vec<String>) {
        let input = {
            let reflection = &self.engine.reflection;
            let mut dom = self.engine.state.borrow_mut();
            let id = crate::instance::create_named(&mut dom, reflection, reflection.class_id("InputObject").unwrap(), "InputObject");
            for (name, item) in [("UserInputType", "Keyboard"), ("KeyCode", key), ("UserInputState", at)] {
                let item = reflection.enum_item(name, item).unwrap();
                crate::instance::raw_set_silent(&mut dom, reflection, id, reflection.name_id(name).unwrap(), Value::EnumItem(item));
            }
            id
        };
        let took = proximity_prompts::deliver(&self.engine, input);
        (took, self.frames(1.0 / 60.0))
    }

    /// What the frames of `seconds` logged
    fn frames(&self, seconds: f64) -> Vec<String> {
        let now = self.engine.state.borrow().sched.now;
        scheduler::run_until(&self.lua, &self.engine, now + seconds).unwrap();
        self.take()
    }

    /// The output the scripts printed so far, taken (the engine's `missing` lines left out: [`Run::missing`] reads them)
    fn take(&self) -> Vec<String> {
        let mut state = self.engine.state.borrow_mut();
        let entries = std::mem::take(&mut state.output.entries);
        entries.iter().filter(|e| e.kind != crate::output::MISSING).map(|e| e.message.lines().next().unwrap_or_default().to_string()).collect()
    }

    /// The unemulated members used so far, with their counts
    fn missing(&self) -> Vec<(String, u64)> {
        self.engine.state.borrow().output.missing.clone()
    }

    /// Moves the local character's root to `z` and runs a few frames: what they logged
    fn walk(&self, z: f64) -> Vec<String> {
        self.script(&format!("_G.Root.CFrame = CFrame.new(0, 3, {z})"), 0.0);
        self.frames(0.05)
    }
}

/// A local character whose root is at the origin, a part 20 studs away along -Z with a prompt (no line of sight needed), and a
/// log of the prompt's and the service's events
const SCENE: &str = r##"
    local Service = game:GetService("ProximityPromptService")
    local function Words(...)
        local Out = ""
        for Index = 1, select("#", ...) do
            local Value = select(Index, ...)
            Out ..= " " .. (if typeof(Value) == "EnumItem" or typeof(Value) == "Instance" then Value.Name else tostring(Value))
        end
        return Out
    end
    local C = Instance.new("Model") C.Name = "C"
    local Root = Instance.new("Part") Root.Name = "HumanoidRootPart" Root.Anchored = true Root.CFrame = CFrame.new(0, 3, 0) Root.Parent = C
    C.PrimaryPart = Root
    C.Parent = workspace
    game:GetService("Players").LocalPlayer.Character = C
    _G.Root = Root
    function _G.Prompt(Name, Z)
        local Part = Instance.new("Part") Part.Name = Name Part.Anchored = true Part.CFrame = CFrame.new(0, 3, Z) Part.Parent = workspace
        local Prompt = Instance.new("ProximityPrompt") Prompt.RequiresLineOfSight = false Prompt.Parent = Part
        -- (named as its part, which the service's events print: a destroyed prompt has no parent)
        Prompt.Name = Name
        for _, Event in { "PromptShown", "PromptHidden", "Triggered", "TriggerEnded", "PromptButtonHoldBegan", "PromptButtonHoldEnded" } do
            Prompt[Event]:Connect(function(...) print(Name .. " " .. Event .. Words(...)) end)
        end
        _G[Name] = Prompt
        return Prompt
    end
    for _, Event in { "PromptShown", "PromptHidden", "PromptTriggered", "PromptTriggerEnded", "PromptButtonHoldBegan", "PromptButtonHoldEnded" } do
        Service[Event]:Connect(function(Prompt, ...)
            print("Service " .. Event .. " " .. Prompt.Name .. Words(...))
        end)
    end
"##;

fn lines(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| line.to_string()).collect()
}

/// A prompt within MaxActivationDistance of the local character is shown, its key triggers it on the press and ends the trigger on
/// the release, and it is hidden out of reach (r-interface's play scenario "World input/proximity prompt", a 0.747 client: PromptShown, and
/// PromptTriggered on E; the rest Roblox's documentation)
#[test]
fn a_prompt_in_reach_is_shown_and_its_key_triggers_it() {
    let run = Run::new();
    run.script("_G.Prompt('A', -20)", 0.05);
    assert_eq!(run.take(), Vec::<String>::new(), "20 studs away: out of reach");
    assert_eq!(run.key("E", "Begin"), (false, vec![]), "no prompt shown");
    assert_eq!(run.walk(-14.0), lines(&["A PromptShown Keyboard", "Service PromptShown A Keyboard"]));
    // (its Default GUI is not drawn: the shown prompt reports it)
    assert_eq!(run.missing(), vec![("ProximityPrompt.Style (the Default prompt GUI)".to_string(), 1)]);
    assert_eq!(run.key("F", "Begin"), (false, vec![]), "another key");
    assert_eq!(run.key("E", "Begin").1, lines(&["A Triggered Player", "Service PromptTriggered A Player"]));
    assert_eq!(run.key("E", "Begin"), (false, vec![]), "held already");
    assert_eq!(run.key("E", "End"), (true, lines(&["A TriggerEnded Player", "Service PromptTriggerEnded A Player"])));
    assert_eq!(run.walk(-12.0), Vec::<String>::new(), "still in reach (8 studs)");
    assert_eq!(run.walk(0.0), lines(&["A PromptHidden", "Service PromptHidden A"]));
    // (a disabled prompt and a disabled service show none)
    run.script("_G.A.Enabled = false", 0.0);
    assert_eq!(run.walk(-14.0), Vec::<String>::new());
    run.script("_G.A.Enabled = true game:GetService('ProximityPromptService').Enabled = false", 0.0);
    assert_eq!(run.frames(0.05), Vec::<String>::new());
    run.script("game:GetService('ProximityPromptService').Enabled = true", 0.0);
    assert_eq!(run.frames(0.05), lines(&["A PromptShown Keyboard", "Service PromptShown A Keyboard"]));
}

/// With a HoldDuration the press begins a hold, which triggers that long after; the release ends both. A prompt hidden while held
/// lets go of it first. InputHoldBegin and InputHoldEnd hold a shown prompt as its key does.
#[test]
fn a_hold_triggers_after_its_hold_duration() {
    let run = Run::new();
    run.script("_G.Prompt('A', -5).HoldDuration = 0.25", 0.05);
    run.take();
    assert_eq!(run.key("E", "Begin").1, lines(&["A PromptButtonHoldBegan Player", "Service PromptButtonHoldBegan A Player"]));
    assert_eq!(run.frames(0.1), Vec::<String>::new());
    assert_eq!(run.frames(0.2), lines(&["A Triggered Player", "Service PromptTriggered A Player"]));
    assert_eq!(
        run.key("E", "End").1,
        lines(&["A PromptButtonHoldEnded Player", "Service PromptButtonHoldEnded A Player", "A TriggerEnded Player", "Service PromptTriggerEnded A Player"])
    );
    // (let go before the hold's end: no trigger)
    run.key("E", "Begin");
    assert_eq!(run.key("E", "End").1, lines(&["A PromptButtonHoldEnded Player", "Service PromptButtonHoldEnded A Player"]));
    // (hidden while held)
    run.key("E", "Begin");
    assert_eq!(run.walk(30.0), lines(&["A PromptButtonHoldEnded Player", "Service PromptButtonHoldEnded A Player", "A PromptHidden", "Service PromptHidden A"]));
    assert_eq!(run.key("E", "End"), (false, vec![]));
    // (InputHoldBegin on a prompt not shown does nothing; on a shown one it holds it)
    run.script("_G.A:InputHoldBegin()", 0.05);
    assert_eq!(run.take(), Vec::<String>::new());
    run.walk(0.0);
    run.script("_G.A.HoldDuration = 0 _G.A:InputHoldBegin()", 0.05);
    assert_eq!(run.take(), lines(&["A Triggered Player", "Service PromptTriggered A Player"]));
    run.script("_G.A:InputHoldEnd()", 0.05);
    assert_eq!(run.take(), lines(&["A TriggerEnded Player", "Service PromptTriggerEnded A Player"]));
}

/// Of the prompts in reach the nearest of each key is shown (OnePerButton), AlwaysShow ones all, a OneGlobally one alone; a
/// prompt that needs a line of sight is not shown behind a part
#[test]
fn exclusivity_and_line_of_sight_pick_the_prompts_shown() {
    let run = Run::new();
    run.script("_G.Prompt('A', -6) _G.Prompt('B', -4)", 0.05);
    assert_eq!(run.take(), lines(&["B PromptShown Keyboard", "Service PromptShown B Keyboard"]));
    // (another key, or AlwaysShow: both)
    run.script("_G.A.KeyboardKeyCode = Enum.KeyCode.F", 0.05);
    assert_eq!(run.take(), lines(&["A PromptShown Keyboard", "Service PromptShown A Keyboard"]));
    assert_eq!(run.key("F", "Begin").1, lines(&["A Triggered Player", "Service PromptTriggered A Player"]));
    run.key("F", "End");
    run.script("_G.A.KeyboardKeyCode = Enum.KeyCode.E _G.A.Exclusivity = Enum.ProximityPromptExclusivity.AlwaysShow", 0.05);
    assert_eq!(run.take(), Vec::<String>::new());
    // (the nearer one OneGlobally: it alone, the AlwaysShow one aside)
    run.script("_G.Prompt('C', -2).Exclusivity = Enum.ProximityPromptExclusivity.OneGlobally", 0.05);
    assert_eq!(run.take(), lines(&["B PromptHidden", "Service PromptHidden B", "C PromptShown Keyboard", "Service PromptShown C Keyboard"]));
    // (their parts destroyed, they are hidden: their own events are disconnected, the service's fire)
    run.script("_G.C.Parent:Destroy() _G.A.Parent:Destroy()", 0.05);
    assert_eq!(run.take(), lines(&["Service PromptHidden A", "Service PromptHidden C", "B PromptShown Keyboard", "Service PromptShown B Keyboard"]));
    // (a wall between the camera and the prompt hides one that needs a line of sight)
    run.script(
        "workspace.CurrentCamera.CFrame = CFrame.new(0, 3, 10) local Wall = Instance.new('Part') Wall.Anchored = true Wall.Size = Vector3.new(20, 20, 1) Wall.CFrame = CFrame.new(0, 3, 5) Wall.Parent = workspace _G.Wall = Wall",
        0.05,
    );
    assert_eq!(run.take(), Vec::<String>::new(), "B needs no line of sight");
    run.script("_G.B.RequiresLineOfSight = true", 0.05);
    assert_eq!(run.take(), lines(&["B PromptHidden", "Service PromptHidden B"]));
    run.script("_G.Wall:Destroy()", 0.05);
    assert_eq!(run.take(), lines(&["B PromptShown Keyboard", "Service PromptShown B Keyboard"]));
}

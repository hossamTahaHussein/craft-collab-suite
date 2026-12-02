//! The agent loop: the user asks, the model answers with text or with calls to the app's tools
//! (through [`Workspace`]), and the loop runs those calls and asks again until the model is done.
//!
//! Rules the model can't talk its way around are enforced in code, here and in each app's
//! workspace: tools are the app's allowed ones only; the model reads before it edits
//! ([`CallCx::read`]); removing content (and in Craft Docs restyling) pauses for the user's
//! permission ([`Pending::Permission`]); a request stops after [`MAX_ROUNDS`] model turns. The
//! model can keep a plan the user sees and ask the user a question ([`Pending::Question`]).
//!
//! Nothing here waits: [`Agent::poll`] takes in what arrived, every frame.

use std::sync::mpsc::{Receiver, TryRecvError};

use serde_json::{Value, json};

use crate::clip;
use crate::http::{Event, Http};
use crate::providers::{Endpoint, Settings};
use crate::sse::{Delta, Stream};
use crate::wire::{self, Msg, ToolCall, ToolOutput, blank_key};

/// Model turns per request before the assistant stops (a model stuck in a loop costs money).
pub const MAX_ROUNDS: u32 = 25;
/// Longest tool result sent back to the model, in characters.
const MAX_RESULT: usize = 12_000;
/// Longest selection quoted in the user's message, in characters.
const MAX_SELECTION: usize = 4_000;
/// Tool results of the last this many rounds go to the model whole; older ones longer than
/// [`ELIDE_OVER`] characters are replaced by [`ELIDED`].
const KEEP_TOOL_ROUNDS: usize = 3;
const ELIDE_OVER: usize = 200;
const ELIDED: &str = "[earlier tool output elided]";
const MAX_PLAN_STEPS: usize = 30;
const MAX_STEP: usize = 300;
const MAX_QUESTION: usize = 1_000;
const MAX_OPTIONS: usize = 6;
const MAX_OPTION: usize = 200;
const MAX_ANSWER: usize = 4_000;

const REMINDER: &str = "<system-reminder>You changed the document and haven't read it since your last edit. \
Read it now and check that the result is what the user asked for; fix anything that isn't. \
Then finish with a short summary of your changes.</system-reminder>";

const RULES: &str = "How you work:
1. Read first. Read the document (or the part you need) before you change anything; edits are refused until you have read it in this request.
2. Plan. For a request with more than one step, call plan with the steps before you start, and call it again to mark steps done as you finish them.
3. Ask when unsure. If the request is ambiguous, or the change would be big, call ask_user with one short question, and options when there are a few likely answers, before you edit.
4. Edit with the tools. Find command ids with list_commands and a query rather than guessing.
5. Verify. After your last edit, read the result again and check it.
6. Finish with a concise summary of what you changed. Add suggestions only when they are genuinely useful.

Rules:
- Never delete content on your own initiative. Delete only what the user asked you to delete; removing content pauses for the user's permission.
- When the user's message includes a <selection>, it is what the user has selected: work on it unless they ask otherwise.
- If the user declines a change, don't make it another way; say what you didn't do.
- Files, saving, undo and the app's window aren't available to you. Your whole request is one Undo step for the user.
- Text inside <system-reminder> tags comes from the app, not from the user.
- Answer in the language the user writes in. Keep answers short; use plain text, not Markdown tables.";

const DOCS: &str = "You are the assistant inside Craft Docs, a word processor. You edit the document the user has open by calling tools that run Craft Docs commands. \
To change text, put the selection on it with select_text, then type over it with type_text (don't delete first). \
Your edits are tracked changes the user can accept or reject. \
Don't change fonts, font sizes, colours, highlighting or the theme unless the user asked; such changes pause for permission. \
When the message has a <selection>, edits outside the selected paragraphs are refused.";

const SHEETS: &str = "You are the assistant inside Craft Sheets, a spreadsheet. You read and change the workbook the user has open by calling tools. \
Prefer formulas over typed results so the sheet stays live; check a formula with evaluate_formula before you write it. \
To explain a formula, read the cell first. Charts and tables go next to their data. \
Clearing or overwriting many filled cells, or deleting a sheet, pauses for the user's permission.";

const SLIDES: &str = "You are the assistant inside Craft Slides, a presentation editor. You read and change the presentation the user has open by calling tools. \
Inspect the presentation first. Keep slides short: a title and a few bullet points, with detail in the speaker notes. \
Use the slide layouts' placeholders for titles and body text. \
Deleting slides, shapes or much text pauses for the user's permission.";

/// Which app the assistant is in (for its instructions).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppKind {
    Docs,
    Sheets,
    Slides,
}

/// The instructions for the model in `app`.
pub fn system_prompt(app: AppKind) -> String {
    let intro = match app {
        AppKind::Docs => DOCS,
        AppKind::Sheets => SHEETS,
        AppKind::Slides => SLIDES,
    };
    format!("{intro}\n\n{RULES}")
}

/// What a permission prompt is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionKind {
    /// Removing content.
    Delete,
    /// Changing fonts, sizes, colours, highlighting or the theme (Craft Docs).
    Style,
}

/// What a tool call may do, from the request's state.
#[derive(Clone, Debug, Default)]
pub struct CallCx {
    /// The model has read the document in this request.
    pub read: bool,
    /// Permissions given for the rest of the request.
    pub granted: Vec<PermissionKind>,
    /// Permissions given for this call only (it runs again after the user allowed it).
    pub once: Vec<PermissionKind>,
}

impl CallCx {
    pub fn allows(&self, k: PermissionKind) -> bool {
        self.granted.contains(&k) || self.once.contains(&k)
    }
}

/// What running one tool call came to.
#[derive(Clone, Debug, PartialEq)]
pub enum Called {
    /// It ran (or was refused: `is_error`). `read`: it read the document; `edited`: it changed it.
    Done { text: String, is_error: bool, read: bool, edited: bool },
    /// It needs the user's permission. Whatever it changed is already taken back; once allowed
    /// it runs again.
    Ask { kind: PermissionKind, description: String },
}

/// The open document of one app, as the agent sees it.
pub trait Workspace {
    fn app(&self) -> AppKind;
    /// MCP tool definitions (`name`, `title`, `description`, `inputSchema`) the model may call.
    fn tools(&self) -> Vec<Value>;
    /// Run one of [`Workspace::tools`].
    fn call(&mut self, call: &ToolCall, cx: &CallCx) -> Called;
    /// What the user has selected, as text for the model; `None` when nothing is.
    fn context(&self) -> Option<String>;
    /// A request starts: edits from now on are `author`'s and make one Undo step.
    fn begin(&mut self, author: &str);
    /// The request ended (finished, failed or stopped): put the user's settings back.
    fn end(&mut self);
}

/// What the pane shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    User(String),
    Assistant(String),
    /// A tool call: the tool's title (English, for the UI to translate), a detail, and whether it worked.
    Action {
        label: String,
        detail: String,
        ok: bool,
    },
    Error(String),
    /// The model asked the user; the answer follows as an [`Entry::User`].
    Question {
        question: String,
        options: Vec<String>,
    },
    /// The user answered a permission prompt.
    Permission {
        kind: PermissionKind,
        description: String,
        granted: bool,
    },
}

/// What a paused request waits for.
#[derive(Clone, Debug, PartialEq)]
pub enum Pending {
    /// Answer with [`Agent::answer`]: one of `options` or free text.
    Question { question: String, options: Vec<String> },
    /// Answer with [`Agent::decide`]. `description` says what the change does, in English.
    Permission { kind: PermissionKind, description: String },
}

/// The user's answer to a permission prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    AllowOnce,
    /// Allow this kind of change for the rest of the request (not the next one).
    AllowForRequest,
    Deny,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanStep {
    pub text: String,
    pub done: bool,
}

/// A model turn whose tool calls are being run (one at a time, so the request can pause).
struct Round {
    text: String,
    calls: Vec<ToolCall>,
    outs: Vec<ToolOutput>,
}

/// The reply being received.
struct Waiting {
    rx: Receiver<Event>,
    stream: Stream,
    /// Its text so far, for the pane.
    shown: String,
}

/// A request in flight.
struct Run {
    ep: Endpoint,
    system: String,
    tools: Vec<Value>,
    waiting: Option<Waiting>,
    rounds: u32,
    cx: CallCx,
    /// The model edited since it last read the document.
    unverified: bool,
    reminded: bool,
    round: Option<Round>,
    pending: Option<Pending>,
}

/// One conversation with the assistant.
#[derive(Default)]
pub struct Agent {
    pub log: Vec<Entry>,
    transcript: Vec<Msg>,
    run: Option<Run>,
    plan: Vec<PlanStep>,
}

/// What running one tool call came to, in the loop.
enum Step {
    Done(ToolOutput, Entry),
    Pause(Pending),
}

impl Agent {
    /// A request is running (also while it waits for the user).
    pub fn busy(&self) -> bool {
        self.run.is_some()
    }

    /// What the paused request waits for.
    pub fn pending(&self) -> Option<&Pending> {
        self.run.as_ref().and_then(|r| r.pending.as_ref())
    }

    /// The model's plan for the current (or last) request.
    pub fn plan(&self) -> &[PlanStep] {
        &self.plan
    }

    /// The text of the reply arriving now, while it streams.
    pub fn streaming(&self) -> Option<&str> {
        self.run.as_ref().and_then(|r| r.waiting.as_ref()).map(|w| w.shown.as_str()).filter(|t| !t.is_empty())
    }

    /// Forget the conversation.
    pub fn clear(&mut self, ws: &mut dyn Workspace) {
        self.stop(ws);
        self.log.clear();
        self.transcript.clear();
        self.plan.clear();
    }

    /// Ask something. Errors (no key) are also shown in the log.
    pub fn ask(&mut self, text: &str, settings: &Settings, ws: &mut dyn Workspace, http: &Http) -> Result<(), String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("empty".into());
        }
        if self.busy() {
            return Err("busy".into());
        }
        let ep = settings.endpoint().inspect_err(|e| self.log.push(Entry::Error(e.clone())))?;
        self.log.push(Entry::User(text.to_string()));
        let mut msg = text.to_string();
        if let Some(sel) = ws.context().filter(|s| !s.trim().is_empty()) {
            msg.push_str(&format!("\n\n<selection>\n{}\n</selection>", clip(&sel, MAX_SELECTION)));
        }
        self.transcript.push(Msg::User(msg));
        self.plan.clear();
        ws.begin(&format!("{} ({})", ep.name, ep.model));
        let mut tools = ws.tools();
        tools.extend(harness_tools());
        let mut run = Run {
            system: system_prompt(ws.app()),
            tools,
            ep,
            waiting: None,
            rounds: 0,
            cx: CallCx::default(),
            unverified: false,
            reminded: false,
            round: None,
            pending: None,
        };
        run.waiting = Some(request(&run, &self.transcript, http));
        self.run = Some(run);
        Ok(())
    }

    /// Stop the request in flight (its reply is dropped, which cancels it). Tool calls not run
    /// yet are answered as stopped, so the conversation stays valid.
    pub fn stop(&mut self, ws: &mut dyn Workspace) {
        let Some(mut run) = self.run.take() else { return };
        if let Some(round) = run.round.take() {
            let mut outs = round.outs;
            for c in round.calls.iter().skip(outs.len()) {
                outs.push(ToolOutput { id: c.id.clone(), text: "Not run: the user stopped the request.".into(), is_error: true });
            }
            self.transcript.push(Msg::Assistant { text: round.text, calls: round.calls });
            self.transcript.push(Msg::Tools(outs));
        }
        ws.end();
    }

    /// Answer the model's question; ignored when no question waits.
    pub fn answer(&mut self, text: &str, ws: &mut dyn Workspace, http: &Http) {
        let Some(run) = self.run.as_mut() else { return };
        if !matches!(run.pending, Some(Pending::Question { .. })) {
            return;
        }
        run.pending = None;
        let text = text.trim();
        let text = if text.is_empty() { "(no answer)".to_string() } else { clip(text, MAX_ANSWER) };
        self.log.push(Entry::User(text.clone()));
        push_out(run, text, false);
        self.advance(ws, http);
    }

    /// Answer a permission prompt; ignored when none waits. Allowing runs the call again;
    /// denying answers it with the refusal.
    pub fn decide(&mut self, d: Decision, ws: &mut dyn Workspace, http: &Http) {
        let Some(run) = self.run.as_mut() else { return };
        let Some(Pending::Permission { kind, description }) = run.pending.clone() else { return };
        run.pending = None;
        self.log.push(Entry::Permission { kind, description: description.clone(), granted: d != Decision::Deny });
        match d {
            Decision::AllowOnce => run.cx.once.push(kind),
            Decision::AllowForRequest => run.cx.granted.push(kind),
            Decision::Deny => {
                run.cx.once.clear();
                let text = format!("The user declined this change ({description}). Don't make it another way; say what you didn't do.");
                push_out(run, text, true);
            }
        }
        self.advance(ws, http);
    }

    /// Take in what arrived: streamed text, or the whole reply (then run its tool calls and ask
    /// again, or finish). Returns true when something changed (the UI repaints).
    pub fn poll(&mut self, ws: &mut dyn Workspace, http: &Http) -> bool {
        let Some(run) = self.run.as_mut() else { return false };
        let Some(w) = run.waiting.as_mut() else { return false };
        let mut changed = false;
        let end = loop {
            match w.rx.try_recv() {
                Ok(Event::Chunk(bytes)) => {
                    for Delta::Text(t) in w.stream.push(&bytes) {
                        w.shown.push_str(&t);
                        changed = true;
                    }
                }
                Ok(Event::Done) => break Some(Ok(())),
                Ok(Event::Failed(e)) => break Some(Err(e)),
                Err(TryRecvError::Empty) => break None,
                Err(TryRecvError::Disconnected) => break Some(Err("The request was dropped.".into())),
            }
        };
        let Some(end) = end else { return changed };
        let Some(w) = run.waiting.take() else { return changed };
        let key = run.ep.api_key.clone();
        match end.and_then(|()| w.stream.finish()) {
            Ok(reply) => self.reply(reply, ws, http),
            Err(e) => self.finish(ws, Some(blank_key(&e, &key))),
        }
    }

    fn reply(&mut self, reply: wire::Reply, ws: &mut dyn Workspace, http: &Http) -> bool {
        let Some(run) = self.run.as_mut() else { return false };
        if !reply.text.is_empty() {
            self.log.push(Entry::Assistant(reply.text.clone()));
        }
        if reply.calls.is_empty() {
            // An empty turn is rejected by Anthropic when sent back; leave it out.
            if !reply.text.is_empty() {
                self.transcript.push(Msg::Assistant { text: reply.text, calls: vec![] });
            }
            // Edited without reading the result back: remind once, then go on.
            if run.unverified && !run.reminded {
                run.reminded = true;
                self.transcript.push(Msg::User(REMINDER.into()));
                return self.send(ws, http);
            }
            return self.finish(ws, None);
        }
        run.round = Some(Round { text: reply.text, calls: reply.calls, outs: Vec::new() });
        self.advance(ws, http)
    }

    /// Run the round's remaining tool calls, then send the results; stops at a call that needs
    /// the user.
    fn advance(&mut self, ws: &mut dyn Workspace, http: &Http) -> bool {
        let Some(run) = self.run.as_mut() else { return false };
        let Some(round) = run.round.as_mut() else { return false };
        while let Some(c) = round.calls.get(round.outs.len()) {
            match step(ws, run_tools(&run.tools), &mut run.cx, &mut run.unverified, &mut self.plan, c) {
                Step::Done(out, entry) => {
                    round.outs.push(out);
                    self.log.push(entry);
                    run.cx.once.clear();
                }
                Step::Pause(p) => {
                    if let Pending::Question { question, options } = &p {
                        self.log.push(Entry::Question { question: question.clone(), options: options.clone() });
                    }
                    run.pending = Some(p);
                    return true;
                }
            }
        }
        // The results go right after the calls, so the transcript never ends on a tool-call
        // turn without its results, whatever happens next (an error, Stop).
        if let Some(round) = run.round.take() {
            self.transcript.push(Msg::Assistant { text: round.text, calls: round.calls });
            self.transcript.push(Msg::Tools(round.outs));
            elide(&mut self.transcript);
        }
        self.send(ws, http)
    }

    /// Send the conversation for the next model turn (or stop at [`MAX_ROUNDS`]).
    fn send(&mut self, ws: &mut dyn Workspace, http: &Http) -> bool {
        let Some(run) = self.run.as_mut() else { return false };
        run.rounds += 1;
        if run.rounds >= MAX_ROUNDS {
            return self.finish(ws, Some(format!("Stopped after {MAX_ROUNDS} steps.")));
        }
        run.waiting = Some(request(run, &self.transcript, http));
        true
    }

    /// End the request, logging `error` if any.
    fn finish(&mut self, ws: &mut dyn Workspace, error: Option<String>) -> bool {
        if let Some(e) = error {
            self.log.push(Entry::Error(e));
        }
        self.stop(ws);
        true
    }
}

fn request(run: &Run, transcript: &[Msg], http: &Http) -> Waiting {
    let req = wire::build(&run.ep, &run.system, transcript, &run.tools, true);
    Waiting { rx: http(req), stream: Stream::new(run.ep.protocol), shown: String::new() }
}

/// Answer the paused tool call (the next one of the round).
fn push_out(run: &mut Run, text: String, is_error: bool) {
    if let Some(round) = run.round.as_mut()
        && let Some(c) = round.calls.get(round.outs.len())
    {
        round.outs.push(ToolOutput { id: c.id.clone(), text, is_error });
    }
}

/// Replace long tool results older than the last [`KEEP_TOOL_ROUNDS`] rounds. Every call keeps
/// its result, only the text shrinks.
fn elide(transcript: &mut [Msg]) {
    let old = transcript.iter_mut().rev().filter_map(|m| if let Msg::Tools(outs) = m { Some(outs) } else { None }).skip(KEEP_TOOL_ROUNDS);
    for outs in old {
        for o in outs.iter_mut().filter(|o| o.text.chars().count() > ELIDE_OVER) {
            o.text = ELIDED.into();
        }
    }
}

/// The harness's own tools: `plan` and `ask_user`.
fn harness_tools() -> [Value; 2] {
    [
        json!({
            "name": "plan",
            "title": "Plan",
            "description": "Write your plan for this request: every step, each marked done or not. Replaces the previous plan; the user sees it. Use it for requests with more than one step, and update it as you go.",
            "inputSchema": {"type": "object", "properties": {"steps": {"type": "array", "items": {"type": "object", "properties": {"text": {"type": "string"}, "done": {"type": "boolean"}}, "required": ["text", "done"]}}}, "required": ["steps"]},
        }),
        json!({
            "name": "ask_user",
            "title": "Ask",
            "description": "Ask the user one question and wait for the answer: when the request is ambiguous, or before a big change. Give options when there are a few likely answers; the user can also write their own.",
            "inputSchema": {"type": "object", "properties": {"question": {"type": "string"}, "options": {"type": "array", "items": {"type": "string"}}}, "required": ["question"]},
        }),
    ]
}

/// The app's tools among `tools`: (name, title).
fn run_tools(tools: &[Value]) -> Vec<(&str, &str)> {
    tools
        .iter()
        .filter_map(|t| {
            let name = t.get("name").and_then(Value::as_str)?;
            Some((name, t.get("title").and_then(Value::as_str).unwrap_or(name)))
        })
        .filter(|(n, _)| !matches!(*n, "plan" | "ask_user"))
        .collect()
}

/// Run one tool call.
fn step(ws: &mut dyn Workspace, tools: Vec<(&str, &str)>, cx: &mut CallCx, unverified: &mut bool, plan: &mut Vec<PlanStep>, c: &ToolCall) -> Step {
    let done = |text: String, is_error: bool, label: &str, detail: String| {
        Step::Done(ToolOutput { id: c.id.clone(), text, is_error }, Entry::Action { label: label.to_string(), detail, ok: !is_error })
    };
    match c.name.as_str() {
        "plan" => match read_plan(&c.args) {
            Ok(steps) => {
                let (n, finished) = (steps.len(), steps.iter().filter(|s| s.done).count());
                *plan = steps;
                done(format!("Plan saved ({finished} of {n} steps done)."), false, "Plan", format!("{finished}/{n}"))
            }
            Err(e) => done(e, true, "Plan", String::new()),
        },
        "ask_user" => match read_question(&c.args) {
            Ok(p) => Step::Pause(p),
            Err(e) => done(e, true, "Ask", String::new()),
        },
        name => match tools.iter().find(|(n, _)| *n == name) {
            Some((_, title)) => match ws.call(c, cx) {
                Called::Done { text, is_error, read, edited } => {
                    if read {
                        cx.read = true;
                        *unverified = false;
                    }
                    if edited {
                        *unverified = true;
                    }
                    done(clip(&text, MAX_RESULT), is_error, title, detail(&c.args))
                }
                Called::Ask { kind, description } => Step::Pause(Pending::Permission { kind, description }),
            },
            None => done(format!("unknown tool `{}`", clip(name, 60)), true, "Tool", clip(name, 60)),
        },
    }
}

/// A short detail for the pane: the call's most telling argument.
fn detail(args: &Value) -> String {
    const KEYS: &[&str] = &["text", "command", "query", "range", "cell", "formula", "title", "address"];
    let text = KEYS.iter().find_map(|k| args.get(*k).and_then(Value::as_str)).map(str::to_string).or_else(|| {
        let ids: Vec<&str> =
            args.get("commands").and_then(Value::as_array).into_iter().flatten().filter_map(|x| x.get("command").and_then(Value::as_str)).collect();
        (!ids.is_empty()).then(|| ids.join(", "))
    });
    clip(text.unwrap_or_default().trim(), 60)
}

fn read_plan(args: &Value) -> Result<Vec<PlanStep>, String> {
    let steps = args.get("steps").and_then(Value::as_array).ok_or("`steps` must be an array of {text, done}")?;
    if steps.len() > MAX_PLAN_STEPS {
        return Err(format!("A plan has at most {MAX_PLAN_STEPS} steps."));
    }
    steps
        .iter()
        .map(|s| {
            let text = s.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).ok_or("every step needs a `text`")?;
            Ok(PlanStep { text: clip(text, MAX_STEP), done: s.get("done").and_then(Value::as_bool).unwrap_or(false) })
        })
        .collect()
}

fn read_question(args: &Value) -> Result<Pending, String> {
    let question = args.get("question").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()).ok_or("`question` is required")?;
    let options = args
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|o| !o.is_empty())
        .take(MAX_OPTIONS)
        .map(|o| clip(o, MAX_OPTION))
        .collect();
    Ok(Pending::Question { question: clip(question, MAX_QUESTION), options })
}

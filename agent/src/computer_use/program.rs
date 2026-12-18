//! One-shot JavaScript runtime for `computer_run_code`.
//!
//! Each call creates a fresh Boa context, exposes a small `cua` facade over
//! the Computer Use helper and a global `inspect(...)` function, and evaluates
//! the model's code as the body of an async function (top-level `await` and
//! `return` work). Nothing persists between calls: ids, snapshots and JS
//! variables are all recomputed from the helper's latest state.

use anyhow::{anyhow, Result};
use boa_engine::object::builtins::JsPromise;
use boa_engine::object::ObjectInitializer;
use boa_engine::property::Attribute;
use boa_engine::{js_string, Context, JsNativeError, JsResult, JsValue, NativeFunction, Source};
use serde_json::{json, Map, Value};
use std::cell::RefCell;

/// Screenshots attached from one program call. Kept small so a loop that
/// inspects every frame cannot blow up the next model request.
pub const MAX_PROGRAM_IMAGES: usize = 4;

/// Text returned to the model from one program call.
const MAX_OUTPUT_CHARS: usize = 12_000;

/// Guard against accidental infinite loops inside a one-shot program.
const MAX_LOOP_ITERATIONS: u64 = 5_000_000;

#[derive(Debug, Clone)]
pub struct ProgramResult {
    pub text: String,
    pub images: Vec<String>,
}

type HelperCall = Box<dyn Fn(&Value) -> Result<Value>>;

struct ProgramEnv {
    call: HelperCall,
    output: RefCell<ProgramOutput>,
}

#[derive(Default)]
struct ProgramOutput {
    lines: Vec<String>,
    chars: usize,
    truncated: bool,
    images: Vec<String>,
    images_truncated: bool,
}

impl ProgramOutput {
    fn push(&mut self, line: String) {
        if self.chars >= MAX_OUTPUT_CHARS {
            self.truncated = true;
            return;
        }
        let remaining = MAX_OUTPUT_CHARS - self.chars;
        let kept: String = line.chars().take(remaining).collect();
        self.chars += kept.chars().count();
        if kept.chars().count() < line.chars().count() {
            self.truncated = true;
        }
        self.lines.push(kept);
    }

    fn push_image(&mut self, image: String) {
        if self.images.len() >= MAX_PROGRAM_IMAGES {
            self.images_truncated = true;
            return;
        }
        self.images.push(image);
    }

    fn finish_text(&self) -> String {
        let mut text = self.lines.join("\n");
        if self.truncated {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str("...[inspect output truncated]");
        }
        if self.images_truncated {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!(
                "...[additional screenshots omitted; inspect attaches at most {MAX_PROGRAM_IMAGES} images per call]"
            ));
        }
        text
    }
}

/// Execute a one-shot program against the live Computer Use helper.
pub fn run(code: &str) -> Result<ProgramResult> {
    execute_with(code, crate::computer_use::call)
}

fn execute_with<F>(code: &str, call: F) -> Result<ProgramResult>
where
    F: Fn(&Value) -> Result<Value> + 'static,
{
    let mut context = Context::default();
    context
        .runtime_limits_mut()
        .set_loop_iteration_limit(MAX_LOOP_ITERATIONS);
    context.insert_data(ProgramEnv {
        call: Box::new(call),
        output: RefCell::new(ProgramOutput::default()),
    });
    install_globals(&mut context).map_err(|error| anyhow!("JS runtime setup failed: {error}"))?;

    let source = format!("(async () => {{\n{code}\n}})()");
    let value = context
        .eval(Source::from_bytes(source.as_bytes()))
        .map_err(|error| anyhow!("JavaScript error: {error}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("JavaScript program did not return a Promise"))?;
    let promise = JsPromise::from_object(object)
        .map_err(|error| anyhow!("JavaScript program did not return a Promise: {error}"))?;
    context
        .run_jobs()
        .map_err(|error| anyhow!("JavaScript error: {error}"))?;

    let returned = match promise.state() {
        boa_engine::builtins::promise::PromiseState::Fulfilled(value) => value,
        boa_engine::builtins::promise::PromiseState::Rejected(reason) => {
            let (text, _) = inspect_value(&reason, &mut context)
                .map_err(|error| anyhow!("JavaScript error: {error}"))?;
            return Err(anyhow!("{text}"));
        }
        boa_engine::builtins::promise::PromiseState::Pending => {
            return Err(anyhow!(
                "JavaScript program left an unawaited Promise pending; await it or return"
            ));
        }
    };

    let mut output = {
        let env = context
            .get_data::<ProgramEnv>()
            .ok_or_else(|| anyhow!("JS runtime state disappeared"))?;
        let current = env.output.borrow();
        ProgramOutput {
            lines: current.lines.clone(),
            chars: current.chars,
            truncated: current.truncated,
            images: current.images.clone(),
            images_truncated: current.images_truncated,
        }
    };
    // Append a returned value (or screenshot object) after inspected lines.
    if !returned.is_undefined() && !returned.is_null() {
        let (line, image) = inspect_value(&returned, &mut context)
            .map_err(|error| anyhow!("JavaScript result could not be rendered: {error}"))?;
        output.push(line);
        if let Some(image) = image {
            output.push_image(image);
        }
    }
    let mut text = output.finish_text();
    if text.trim().is_empty() {
        text = "Program completed with no inspected output.".to_string();
    }
    Ok(ProgramResult {
        text,
        images: output.images,
    })
}

fn install_globals(context: &mut Context) -> JsResult<()> {
    let mut cua = ObjectInitializer::new(context);
    cua.function(NativeFunction::from_fn_ptr(js_call), js_string!("call"), 1)
        .function(
            NativeFunction::from_fn_ptr(js_frontmost),
            js_string!("frontmost"),
            0,
        )
        .function(NativeFunction::from_fn_ptr(js_tree), js_string!("tree"), 1)
        .function(
            NativeFunction::from_fn_ptr(js_screenshot),
            js_string!("screenshot"),
            1,
        )
        .function(NativeFunction::from_fn_ptr(js_zoom), js_string!("zoom"), 1)
        .function(
            NativeFunction::from_fn_ptr(js_click),
            js_string!("click"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_double_click),
            js_string!("doubleClick"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_right_click),
            js_string!("rightClick"),
            3,
        )
        .function(NativeFunction::from_fn_ptr(js_drag), js_string!("drag"), 5)
        .function(
            NativeFunction::from_fn_ptr(js_scroll),
            js_string!("scroll"),
            2,
        )
        .function(NativeFunction::from_fn_ptr(js_type), js_string!("type"), 2)
        .function(NativeFunction::from_fn_ptr(js_key), js_string!("key"), 2)
        .function(NativeFunction::from_fn_ptr(js_wait), js_string!("wait"), 1)
        .function(
            NativeFunction::from_fn_ptr(js_invoke),
            js_string!("invoke"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_select),
            js_string!("select"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_set_value),
            js_string!("setValue"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_perform_action),
            js_string!("performAction"),
            4,
        )
        .function(
            NativeFunction::from_fn_ptr(js_select_text),
            js_string!("selectText"),
            3,
        )
        .function(
            NativeFunction::from_fn_ptr(js_list_actions),
            js_string!("listActions"),
            2,
        )
        .function(
            NativeFunction::from_fn_ptr(js_batch),
            js_string!("batch"),
            2,
        );
    let cua = cua.build();
    context.register_global_property(js_string!("cua"), cua, Attribute::all())?;
    context.register_global_builtin_callable(
        js_string!("inspect"),
        1,
        NativeFunction::from_fn_ptr(js_inspect),
    )?;
    Ok(())
}

fn js_error(message: impl Into<String>) -> boa_engine::JsError {
    JsNativeError::error().with_message(message.into()).into()
}

fn type_error(message: impl Into<String>) -> boa_engine::JsError {
    JsNativeError::typ().with_message(message.into()).into()
}

fn arg_value(args: &[JsValue], index: usize) -> Option<&JsValue> {
    args.get(index)
        .filter(|value| !value.is_undefined() && !value.is_null())
}

fn arg_string(
    args: &[JsValue],
    index: usize,
    method: &str,
    name: &str,
    context: &mut Context,
) -> JsResult<String> {
    let value = arg_value(args, index).ok_or_else(|| {
        type_error(format!(
            "cua.{method} requires `{name}` as argument {}",
            index + 1
        ))
    })?;
    Ok(value.to_string(context)?.to_std_string_escaped())
}

fn arg_number(
    args: &[JsValue],
    index: usize,
    method: &str,
    name: &str,
    context: &mut Context,
) -> JsResult<i64> {
    let value = arg_value(args, index).ok_or_else(|| {
        type_error(format!(
            "cua.{method} requires `{name}` as argument {}",
            index + 1
        ))
    })?;
    let number = value.to_number(context)?;
    if !number.is_finite() {
        return Err(type_error(format!(
            "cua.{method}: `{name}` must be a finite number"
        )));
    }
    Ok(number.trunc() as i64)
}

fn arg_json(args: &[JsValue], index: usize, context: &mut Context) -> JsResult<Option<Value>> {
    let Some(value) = arg_value(args, index) else {
        return Ok(None);
    };
    value.to_json(context)
}

fn arg_object(
    args: &[JsValue],
    index: usize,
    method: &str,
    context: &mut Context,
) -> JsResult<Option<Map<String, Value>>> {
    let Some(value) = arg_value(args, index) else {
        return Ok(None);
    };
    match value.to_json(context)? {
        Some(Value::Object(map)) => Ok(Some(map)),
        Some(Value::Null) | None => Ok(None),
        Some(other) => Err(type_error(format!(
            "cua.{method}: argument {} must be a plain object, got {other}",
            index + 1
        ))),
    }
}

fn merge_options(request: &mut Map<String, Value>, options: Option<Map<String, Value>>) {
    if let Some(options) = options {
        request.extend(options);
    }
}

fn response_text(response: &Value) -> String {
    response
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("ok")
        .to_string()
}

fn call_raw(context: &mut Context, request: &Value) -> JsResult<Value> {
    let env = context
        .get_data::<ProgramEnv>()
        .ok_or_else(|| js_error("internal error: program runtime missing"))?;
    (env.call)(request).map_err(|error| js_error(error.to_string()))
}

fn call_text(context: &mut Context, request: &Value) -> JsResult<JsValue> {
    let response = call_raw(context, request)?;
    Ok(js_string!(response_text(&response)).into())
}

fn call_json(context: &mut Context, request: &Value) -> JsResult<JsValue> {
    let response = call_raw(context, request)?;
    JsValue::from_json(&response, context)
}

fn text_request(
    context: &mut Context,
    command: &str,
    args: &[JsValue],
    id_index: usize,
    id_name: &str,
    options_index: usize,
) -> JsResult<JsValue> {
    let id = arg_string(args, id_index, command, id_name, context)?;
    let mut request = Map::new();
    merge_options(
        &mut request,
        arg_object(args, options_index, command, context)?,
    );
    request.insert("command".into(), json!(command));
    request.insert("id".into(), json!(id));
    call_text(context, &Value::Object(request))
}

fn pointer_request(context: &mut Context, command: &str, args: &[JsValue]) -> JsResult<JsValue> {
    let mut request = Map::new();
    if let Some(Value::Object(map)) = arg_json(args, 0, context)? {
        request.extend(map);
        merge_options(&mut request, arg_object(args, 1, command, context)?);
    } else {
        let x = arg_number(args, 0, command, "x", context)?;
        let y = arg_number(args, 1, command, "y", context)?;
        merge_options(&mut request, arg_object(args, 2, command, context)?);
        request.insert("x".into(), json!(x));
        request.insert("y".into(), json!(y));
    }
    request.insert("command".into(), json!(command));
    call_text(context, &Value::Object(request))
}

fn js_call(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = match arg_json(args, 0, context)? {
        Some(Value::Object(map)) => map,
        Some(_) => {
            return Err(type_error(
                "cua.call(request): request must be a plain object",
            ))
        }
        None => return Err(type_error("cua.call(request): request is required")),
    };
    if !request.contains_key("command") {
        if let Some(action) = request.remove("action") {
            request.insert("command".into(), action);
        }
    }
    call_json(context, &Value::Object(request))
}

fn js_frontmost(_this: &JsValue, _args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let response = call_raw(context, &json!({"command": "frontmost"}))?;
    let frontmost = response.get("frontmost").cloned().unwrap_or(response);
    JsValue::from_json(&frontmost, context)
}

fn js_tree(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = Map::new();
    match arg_value(args, 0) {
        Some(value) if value.is_string() => {
            let app = value.to_string(context)?.to_std_string_escaped();
            request.insert("app".into(), json!(app));
        }
        _ => merge_options(&mut request, arg_object(args, 0, "tree", context)?),
    }
    request.insert("command".into(), json!("tree"));
    call_text(context, &Value::Object(request))
}

fn js_screenshot(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = Map::new();
    match arg_value(args, 0) {
        Some(value) if value.is_string() => {
            let app = value.to_string(context)?.to_std_string_escaped();
            request.insert("app".into(), json!(app));
        }
        _ => merge_options(&mut request, arg_object(args, 0, "screenshot", context)?),
    }
    request.insert("command".into(), json!("screenshot"));
    call_json(context, &Value::Object(request))
}

fn js_zoom(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = arg_object(args, 0, "zoom", context)?
        .ok_or_else(|| type_error("cua.zoom({x, y, w, h, ...}): argument 1 must be an object"))?;
    request.insert("command".into(), json!("zoom"));
    call_json(context, &Value::Object(request))
}

fn js_click(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    pointer_request(context, "click", args)
}

fn js_double_click(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    pointer_request(context, "double_click", args)
}

fn js_right_click(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    pointer_request(context, "right_click", args)
}

fn js_drag(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = Map::new();
    if let Some(Value::Object(map)) = arg_json(args, 0, context)? {
        request.extend(map);
        merge_options(&mut request, arg_object(args, 1, "drag", context)?);
    } else {
        let x1 = arg_number(args, 0, "drag", "x1", context)?;
        let y1 = arg_number(args, 1, "drag", "y1", context)?;
        let x2 = arg_number(args, 2, "drag", "x2", context)?;
        let y2 = arg_number(args, 3, "drag", "y2", context)?;
        merge_options(&mut request, arg_object(args, 4, "drag", context)?);
        request.insert("x1".into(), json!(x1));
        request.insert("y1".into(), json!(y1));
        request.insert("x2".into(), json!(x2));
        request.insert("y2".into(), json!(y2));
    }
    request.insert("command".into(), json!("drag"));
    call_text(context, &Value::Object(request))
}

fn js_scroll(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut request = Map::new();
    if let Some(Value::Object(map)) = arg_json(args, 0, context)? {
        request.extend(map);
        merge_options(&mut request, arg_object(args, 1, "scroll", context)?);
    } else {
        let dy = arg_number(args, 0, "scroll", "dy", context)?;
        merge_options(&mut request, arg_object(args, 1, "scroll", context)?);
        request.insert("dy".into(), json!(dy));
    }
    request.insert("command".into(), json!("scroll"));
    call_text(context, &Value::Object(request))
}

fn js_type(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let text = arg_string(args, 0, "type", "text", context)?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 1, "type", context)?);
    request.insert("command".into(), json!("type"));
    request.insert("text".into(), json!(text));
    request.insert("refreshTree".into(), json!(true));
    call_text(context, &Value::Object(request))
}

fn js_key(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let key = arg_string(args, 0, "key", "key", context)?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 1, "key", context)?);
    request.insert("command".into(), json!("key"));
    request.insert("key".into(), json!(key));
    request.insert("refreshTree".into(), json!(true));
    call_text(context, &Value::Object(request))
}

fn js_wait(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ms = arg_number(args, 0, "wait", "ms", context)?;
    call_text(context, &json!({"command": "wait", "ms": ms}))
}

fn js_invoke(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    text_request(context, "invoke", args, 0, "id", 1)
}

fn js_select(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    text_request(context, "select", args, 0, "id", 1)
}

fn js_list_actions(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    text_request(context, "list_actions", args, 0, "id", 1)
}

fn js_set_value(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let id = arg_string(args, 0, "setValue", "id", context)?;
    let value = arg_json(args, 1, context)?
        .ok_or_else(|| type_error("cua.setValue(id, value): argument 2 is required"))?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 2, "setValue", context)?);
    request.insert("command".into(), json!("set_value"));
    request.insert("id".into(), json!(id));
    request.insert("value".into(), value);
    call_text(context, &Value::Object(request))
}

fn js_perform_action(
    _this: &JsValue,
    args: &[JsValue],
    context: &mut Context,
) -> JsResult<JsValue> {
    let id = arg_string(args, 0, "performAction", "id", context)?;
    let action = arg_string(args, 1, "performAction", "axAction", context)?;
    let argument = arg_json(args, 2, context)?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 3, "performAction", context)?);
    request.insert("command".into(), json!("perform_action"));
    request.insert("id".into(), json!(id));
    request.insert("axAction".into(), json!(action));
    if let Some(argument) = argument {
        request.insert("argument".into(), argument);
    }
    call_text(context, &Value::Object(request))
}

fn js_select_text(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let id = arg_string(args, 0, "selectText", "id", context)?;
    let text = arg_string(args, 1, "selectText", "text", context)?;
    let mut request = Map::new();
    merge_options(&mut request, arg_object(args, 2, "selectText", context)?);
    request.insert("command".into(), json!("select_text"));
    request.insert("id".into(), json!(id));
    request.insert("text".into(), json!(text));
    call_text(context, &Value::Object(request))
}

fn js_batch(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let Some(actions) = arg_json(args, 0, context)? else {
        return Err(type_error(
            "cua.batch(actions, options?): argument 1 must be an array",
        ));
    };
    let Value::Array(items) = actions else {
        return Err(type_error(
            "cua.batch(actions, options?): argument 1 must be an array",
        ));
    };
    if items.is_empty() {
        return Err(type_error("cua.batch: actions must not be empty"));
    }
    let mut normalized = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        let Some(mut map) = item.as_object().cloned() else {
            return Err(type_error(format!(
                "cua.batch: actions[{}] must be an object",
                index + 1
            )));
        };
        if !map.contains_key("command") {
            if let Some(action) = map.remove("action") {
                map.insert("command".into(), action);
            } else {
                return Err(type_error(format!(
                    "cua.batch: actions[{}] needs `action` or `command`",
                    index + 1
                )));
            }
        }
        map.remove("refreshTree");
        if map.get("command").and_then(Value::as_str).is_none() {
            return Err(type_error(format!(
                "cua.batch: actions[{}].action must be a string",
                index + 1
            )));
        }
        normalized.push(Value::Object(map));
    }

    let mut request = Map::new();
    let mut observe = "auto".to_string();
    if let Some(value) = arg_value(args, 1) {
        if value.is_string() {
            observe = value.to_string(context)?.to_std_string_escaped();
        } else {
            let mut options = arg_object(args, 1, "batch", context)?.unwrap_or_default();
            if let Some(value) = options.remove("observe") {
                observe = value
                    .as_str()
                    .ok_or_else(|| type_error("cua.batch: observe must be a string"))?
                    .to_string();
            }
            request.extend(options);
        }
    }
    let observe = observe.trim().to_ascii_lowercase();
    if !matches!(observe.as_str(), "auto" | "ax" | "screenshot") {
        return Err(type_error(
            "cua.batch: observe must be one of auto, ax, screenshot",
        ));
    }
    let all_ax = normalized.iter().all(|item| {
        matches!(
            item.get("command").and_then(Value::as_str),
            Some("invoke" | "select" | "type" | "key" | "wait")
        )
    });
    let refresh_tree = observe == "ax" || (observe == "auto" && all_ax);
    request.insert("command".into(), json!("batch"));
    request.insert("actions".into(), Value::Array(normalized));
    request.insert("observe".into(), json!(observe));
    request.insert("refreshTree".into(), json!(refresh_tree));
    if refresh_tree {
        call_text(context, &Value::Object(request))
    } else {
        // Mirror the `computer` tool's action=batch: run the pixel chain, then
        // capture one fresh frame. Returning the screenshot object lets the
        // script pass it to `inspect` to attach the image.
        call_raw(context, &Value::Object(request))?;
        call_json(
            context,
            &json!({
                "command": "screenshot",
                "waitForNewFrameMs": 50,
                "followApp": true
            }),
        )
    }
}

fn js_inspect(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut parts = Vec::with_capacity(args.len());
    let mut images = Vec::new();
    for arg in args {
        let (text, image) = inspect_value(arg, context)?;
        parts.push(text);
        if let Some(image) = image {
            images.push(image);
        }
    }
    let line = parts.join(" ");
    let env = context
        .get_data::<ProgramEnv>()
        .ok_or_else(|| js_error("internal error: program runtime missing"))?;
    let mut output = env.output.borrow_mut();
    output.push(line);
    for image in images {
        output.push_image(image);
    }
    Ok(JsValue::undefined())
}

/// Render one JS value for `inspect` / a returned value. A screenshot object
/// (from `cua.screenshot`/`cua.zoom`) becomes its caption plus an attachment
/// instead of dumping base64 into the text output.
fn inspect_value(value: &JsValue, context: &mut Context) -> JsResult<(String, Option<String>)> {
    let json = value.to_json(context).ok().flatten();
    if let Some(json) = &json {
        if let Some(observation) = crate::computer_use::observation_from_response(0, json) {
            return Ok((
                observation.caption,
                observation.image_data_urls.into_iter().next(),
            ));
        }
    }
    Ok((render_value(value, json.as_ref(), context), None))
}

fn render_value(value: &JsValue, json: Option<&Value>, context: &mut Context) -> String {
    match json {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::Object(map)) if map.is_empty() => stringify_js(value, context),
        Some(other) => serde_json::to_string_pretty(other).unwrap_or_else(|_| other.to_string()),
        None => stringify_js(value, context),
    }
}

fn stringify_js(value: &JsValue, context: &mut Context) -> String {
    value
        .to_string(context)
        .map(|text| text.to_std_string_escaped())
        .unwrap_or_else(|_| format!("{}", value.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn run_mock<F>(code: &str, handler: F) -> (Result<ProgramResult>, Vec<Value>)
    where
        F: Fn(&Value) -> Result<Value> + 'static,
    {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let result = execute_with(code, move |request| {
            seen.lock().unwrap().push(request.clone());
            handler(request)
        });
        let recorded = requests.lock().unwrap().clone();
        (result, recorded)
    }

    fn ok_text(request: &Value) -> Result<Value> {
        let text = request
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                request
                    .get("value")
                    .map(|value| value.to_string().trim_matches('"').to_string())
            })
            .unwrap_or_else(|| "ok".to_string());
        Ok(json!({"ok": true, "text": text}))
    }

    #[test]
    fn loops_and_top_level_await_call_helper() {
        let (result, requests) = run_mock(
            r#"
            let total = 0;
            for (let i = 1; i <= 3; i++) {
              const text = await cua.setValue("field-" + i, i);
              total += Number(text);
            }
            inspect("sum", await Promise.resolve(total));
            "#,
            ok_text,
        );
        let result = result.unwrap();
        assert!(result.text.contains("sum 6"), "{}", result.text);
        assert!(result.images.is_empty());
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0]["command"], "set_value");
        assert_eq!(requests[0]["id"], "field-1");
        assert_eq!(requests[0]["value"], 1);
        assert_eq!(requests[2]["id"], "field-3");
        assert_eq!(requests[2]["value"], 3);
    }

    #[test]
    fn inspect_attaches_screenshot_objects_and_caps_images() {
        let (result, requests) = run_mock(
            r#"
            inspect("first", await cua.screenshot({ app: "Calculator" }));
            inspect(await cua.zoom({ x: 0, y: 0, w: 10, h: 10 }));
            inspect(await cua.screenshot());
            inspect(await cua.screenshot());
            inspect(await cua.screenshot());
            "#,
            |request| {
                let _ = request;
                Ok(json!({
                    "ok": true,
                    "text": "Screenshot 10x10",
                    "image": "aGVsbG8=",
                    "imageWidth": 10,
                    "imageHeight": 10
                }))
            },
        );
        let result = result.unwrap();
        assert!(
            result.text.contains("first Screenshot 10x10"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("additional screenshots omitted"),
            "{}",
            result.text
        );
        assert_eq!(result.images.len(), MAX_PROGRAM_IMAGES);
        assert!(result
            .images
            .iter()
            .all(|image| image.starts_with("data:image/jpeg;base64,")));
        assert_eq!(requests[0]["command"], "screenshot");
        assert_eq!(requests[0]["app"], "Calculator");
        assert_eq!(requests[1]["command"], "zoom");
        assert_eq!(requests[1]["w"], 10);
    }

    #[test]
    fn facade_maps_arguments_and_batch_options_to_helper_requests() {
        let (result, requests) = run_mock(
            r#"
            inspect(await cua.click(10, 20, { app: "Calculator" }));
            inspect(await cua.click({ x: 500, y: 250, relative: true }));
            inspect(await cua.doubleClick(1, 2));
            inspect(await cua.rightClick(3, 4));
            inspect(await cua.drag(1, 2, 3, 4, { relative: true }));
            inspect(await cua.scroll(-2, { x: 5, y: 6, relative: true }));
            inspect(await cua.type("hi", { app: "TextEdit" }));
            inspect(await cua.key("return"));
            inspect(await cua.wait(50));
            inspect(await cua.invoke("7", { app: "Calc" }));
            inspect(await cua.select("10"));
            inspect(await cua.setValue("8", "Ada"));
            inspect(await cua.performAction("9", "AXShowMenu", { "key": "value" }));
            inspect(await cua.selectText("9", "Ada", { prefix: "N", selectionType: "cursor_after" }));
            inspect(await cua.listActions("9"));
            inspect(await cua.batch([
              { action: "click", x: 1, y: 2 },
              { action: "type", text: "x" }
            ]));
            inspect(await cua.batch([
              { action: "invoke", id: "1" },
              { action: "wait", ms: 5 }
            ], { observe: "ax" }));
            inspect(await cua.tree("Notes"));
            inspect(await cua.frontmost());
            "#,
            |request| match request["command"].as_str() {
                Some("frontmost") => Ok(json!({
                    "ok": true,
                    "frontmost": {"app": "Calculator", "bundleId": "com.apple.calculator"}
                })),
                Some("screenshot") => Ok(json!({
                    "ok": true,
                    "text": "Screenshot 10x10",
                    "image": "aGVsbG8=",
                    "imageWidth": 10,
                    "imageHeight": 10
                })),
                _ => ok_text(request),
            },
        );
        let result = result.unwrap();
        assert!(result.text.contains("Calculator"), "{}", result.text);
        assert_eq!(requests.len(), 20);
        assert_eq!(result.images.len(), 1);

        assert_eq!(requests[0]["command"], "click");
        assert_eq!(requests[0]["x"], 10);
        assert_eq!(requests[0]["app"], "Calculator");
        assert_eq!(requests[1]["relative"], true);
        assert_eq!(requests[2]["command"], "double_click");
        assert_eq!(requests[3]["command"], "right_click");
        assert_eq!(requests[4]["command"], "drag");
        assert_eq!(requests[4]["x2"], 3);
        assert_eq!(requests[4]["relative"], true);
        assert_eq!(requests[5]["command"], "scroll");
        assert_eq!(requests[5]["dy"], -2);
        assert_eq!(requests[5]["relative"], true);
        assert_eq!(requests[6]["refreshTree"], true);
        assert_eq!(requests[7]["refreshTree"], true);
        assert_eq!(requests[8]["ms"], 50);
        assert_eq!(requests[9]["command"], "invoke");
        assert_eq!(requests[9]["app"], "Calc");
        assert_eq!(requests[10]["command"], "select");
        assert_eq!(requests[11]["command"], "set_value");
        assert_eq!(requests[12]["argument"]["key"], "value");
        assert_eq!(requests[13]["command"], "select_text");
        assert_eq!(requests[13]["prefix"], "N");
        assert_eq!(requests[14]["command"], "list_actions");

        let pixel_batch = &requests[15];
        assert_eq!(pixel_batch["command"], "batch");
        assert_eq!(pixel_batch["refreshTree"], false);
        assert_eq!(pixel_batch["actions"][0]["command"], "click");
        assert_eq!(pixel_batch["actions"][1]["command"], "type");
        assert_eq!(requests[16]["command"], "screenshot");
        assert_eq!(requests[16]["followApp"], true);
        assert_eq!(requests[18]["command"], "tree");
        assert_eq!(requests[18]["app"], "Notes");
        assert_eq!(requests[19]["command"], "frontmost");
        let ax_batch = &requests[17];
        assert_eq!(ax_batch["refreshTree"], true);
        assert_eq!(ax_batch["observe"], "ax");
    }

    #[test]
    fn helper_errors_can_be_caught_and_surface_when_uncaught() {
        let (caught, _) = run_mock(
            r#"
            try { await cua.invoke("bad"); }
            catch (error) { inspect("caught", error.message); }
            "#,
            |_| Err(anyhow!("[stale_element] tree changed")),
        );
        let caught = caught.unwrap();
        assert!(caught.text.contains("caught"), "{}", caught.text);
        assert!(
            caught.text.contains("[stale_element] tree changed"),
            "{}",
            caught.text
        );

        let (uncaught, _) = run_mock("await cua.invoke('bad');", |_| {
            Err(anyhow!("[stale_element] tree changed"))
        });
        let error = uncaught.unwrap_err().to_string();
        assert!(error.contains("[stale_element] tree changed"), "{error}");
    }

    #[test]
    fn syntax_error_empty_program_and_returned_values_are_reported() {
        let (syntax, _) = run_mock("const = ;", ok_text);
        assert!(syntax.unwrap_err().to_string().contains("JavaScript"));
        let (empty, _) = run_mock("", ok_text);
        assert_eq!(
            empty.unwrap().text,
            "Program completed with no inspected output."
        );
        let (returned, _) = run_mock("return { answer: 42, ok: true };", ok_text);
        let text = returned.unwrap().text;
        assert!(text.contains("\"answer\": 42"), "{text}");
        assert!(text.contains("\"ok\": true"), "{text}");
        let (ret_screenshot, _) = run_mock("return await cua.screenshot();", |_| {
            Ok(json!({
                "ok": true, "text": "Screenshot 4x5",
                "image": "aGVsbG8=", "imageWidth": 4, "imageHeight": 5
            }))
        });
        let ret_screenshot = ret_screenshot.unwrap();
        assert_eq!(ret_screenshot.images.len(), 1);
        assert!(ret_screenshot.text.contains("Screenshot 4x5"));
        assert!(!ret_screenshot.text.contains("aGVsbG8="));
    }

    #[test]
    fn infinite_loops_hit_the_runtime_limit() {
        let (result, _) = run_mock("while (true) {}", ok_text);
        assert!(result.is_err());
    }
}

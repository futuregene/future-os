use crate::backend::{ax_line, AxNode, AxTree};
use crate::protocol::HelperError;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};
use zbus::blocking::{connection::Builder, Connection};
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Value as ZValue};

const REGISTRY_DEST: &str = "org.a11y.atspi.Registry";
const ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const ACTION: &str = "org.a11y.atspi.Action";
const SELECTION: &str = "org.a11y.atspi.Selection";
const TEXT: &str = "org.a11y.atspi.Text";

const STATE_ENABLED: u32 = 8;
const STATE_FOCUSED: u32 = 12;
const STATE_SELECTABLE: u32 = 22;
const STATE_SELECTED: u32 = 23;
const STATE_SHOWING: u32 = 25;

/// Maximum number of characters copied into a tree node's `value` for a
/// document/text control. Large documents are read only up to this limit and
/// marked as truncated so a tree read does not pull an unbounded string over
/// D-Bus; `select_text` still reads the full text so matching stays exact.
const MAX_TREE_TEXT_CHARS: i32 = 8192;

/// Fields fetched in one `org.freedesktop.DBus.Properties.GetAll` call on the
/// AT-SPI Accessible interface. Every field stays `Option` so a service that
/// exposes only a subset of the properties falls back to the legacy per-field
/// method calls for the missing ones.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct AccessibleProperties {
    pub name: Option<String>,
    pub description: Option<String>,
    pub role_name: Option<String>,
    pub interfaces: Option<Vec<String>>,
    pub states: Option<Vec<u32>>,
}

fn value_ref_as_string(value: &ZValue<'_>) -> Option<String> {
    match value {
        ZValue::Str(text) => Some(text.as_str().to_string()),
        ZValue::ObjectPath(path) => Some(path.as_str().to_string()),
        // `Properties.Get` returns a variant; some zbus paths preserve that
        // wrapper while `GetAll` map entries are already unwrapped. Accept
        // both so reading Name/Description never depends on which layer is
        // peeled by the transport.
        ZValue::Value(inner) => value_ref_as_string(inner),
        _ => None,
    }
}

fn value_as_string(value: &OwnedValue) -> Option<String> {
    value_ref_as_string(value)
}

fn value_as_string_vec(value: &OwnedValue) -> Option<Vec<String>> {
    match &**value {
        ZValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                match item {
                    ZValue::Str(text) => out.push(text.as_str().to_string()),
                    ZValue::ObjectPath(path) => out.push(path.as_str().to_string()),
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn value_as_u32_vec(value: &OwnedValue) -> Option<Vec<u32>> {
    match &**value {
        ZValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                let number = match item {
                    ZValue::U32(number) => *number,
                    ZValue::I32(number) if *number >= 0 => *number as u32,
                    _ => return None,
                };
                out.push(number);
            }
            Some(out)
        }
        _ => None,
    }
}

/// Decode the `a{sv}` map returned by `Properties.GetAll` for the Accessible
/// interface. Unknown keys are ignored; malformed values leave that field
/// absent so the caller can use the per-method fallback.
pub fn parse_accessible_properties(values: &HashMap<String, OwnedValue>) -> AccessibleProperties {
    AccessibleProperties {
        name: values.get("Name").and_then(value_as_string),
        description: values.get("Description").and_then(value_as_string),
        role_name: values.get("RoleName").and_then(value_as_string),
        interfaces: values.get("Interfaces").and_then(value_as_string_vec),
        states: values.get("State").and_then(value_as_u32_vec),
    }
}

/// Decide whether a read-only AT-SPI failure should trigger one reconnect
/// retry on a fresh bus connection. Transport errors and `ax_unavailable`
/// count; ordinary validation errors do not.
pub fn should_retry_on_fresh_connection(closed: bool, error_code: &str) -> bool {
    closed || error_code == "ax_unavailable"
}

/// Bounds of the text slice shown for a large document. Selection wins, then
/// the viewport around the caret; without either the prefix is returned. The
/// returned `(start, end, truncated)` uses character offsets and always keeps
/// at least one character when the document is non-empty.
#[allow(clippy::type_complexity)]
pub fn text_window_bounds(
    total: i32,
    limit: i32,
    selection: Option<(i32, i32)>,
    caret: Option<i32>,
) -> (i32, i32, bool) {
    let total = total.max(0);
    let limit = limit.max(1);
    if total <= limit {
        return (0, total, false);
    }
    let mut start = if let Some((sel_start, sel_end)) = selection {
        let sel_start = sel_start.clamp(0, total);
        let sel_end = sel_end.clamp(sel_start, total);
        if sel_end > sel_start {
            if sel_end - sel_start >= limit {
                sel_start
            } else {
                (sel_start - limit / 2).max(0)
            }
        } else {
            0
        }
    } else {
        match caret {
            Some(caret) if caret > 0 => caret.saturating_sub(limit / 4),
            _ => 0,
        }
    };
    start = start.clamp(0, (total - limit).max(0));
    let end = (start + limit).min(total);
    (start, end, true)
}

#[derive(Debug, Clone)]
pub struct LinuxAxTarget {
    pub service: String,
    pub path: String,
    pub parent_service: String,
    pub parent_path: String,
    pub child_index: i32,
    pub role: String,
}

pub struct LinuxAxContext<'a> {
    pub conn: &'a Connection,
    pub max_elements: usize,
    pub max_depth: usize,
    pub visited: usize,
    pub truncated: bool,
    pub next_id: usize,
    pub targets: HashMap<String, LinuxAxTarget>,
    pub lines: Vec<AxNode>,
}

struct BusCache {
    address: String,
    conn: Connection,
}

static BUS_CACHE: OnceLock<Mutex<Option<BusCache>>> = OnceLock::new();
static SESSION_CACHE: OnceLock<Mutex<Option<Connection>>> = OnceLock::new();

fn lock_bus_cache() -> MutexGuard<'static, Option<BusCache>> {
    BUS_CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock_session_cache() -> MutexGuard<'static, Option<Connection>> {
    SESSION_CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Return a connection to the AT-SPI accessibility bus, reusing the cached one
/// while its resolved address is unchanged and the socket is still open. A new
/// connection is built if `AT_SPI_BUS_ADDRESS` changed or the cached connection
/// closed (for example after an at-spi-bus restart).
pub fn connect_a11y_bus() -> Result<Connection, HelperError> {
    let address = resolve_bus_address()?;
    {
        let guard = lock_bus_cache();
        if let Some(cache) = guard.as_ref() {
            if cache.address == address && !cache.conn.is_closed() {
                return Ok(cache.conn.clone());
            }
        }
    }
    let conn = build_connection(address.as_str())?;
    let mut guard = lock_bus_cache();
    if let Some(cache) = guard.as_ref() {
        if cache.address == address && !cache.conn.is_closed() {
            return Ok(cache.conn.clone());
        }
    }
    *guard = Some(BusCache {
        address,
        conn: conn.clone(),
    });
    Ok(conn)
}

/// Drop the cached AT-SPI connection and build a fresh one once. Used for the
/// single reconnect retry of read-only operations after a bus restart.
fn force_reconnect_a11y_bus() -> Result<Connection, HelperError> {
    *lock_bus_cache() = None;
    connect_a11y_bus()
}

/// Run a read-only AT-SPI operation, retrying once on a fresh connection when
/// the cached socket died or the bus was unavailable. Mutating operations must
/// not use this, because replaying a dispatched action could duplicate it.
fn with_readonly_bus<T>(
    mut op: impl FnMut(&Connection) -> Result<T, HelperError>,
) -> Result<T, HelperError> {
    let conn = connect_a11y_bus()?;
    match op(&conn) {
        Ok(value) => Ok(value),
        Err(error) => {
            if !should_retry_on_fresh_connection(conn.is_closed(), error.code) {
                return Err(error);
            }
            let fresh = force_reconnect_a11y_bus()?;
            op(&fresh)
        }
    }
}

fn resolve_bus_address() -> Result<String, HelperError> {
    if let Ok(address) = std::env::var("AT_SPI_BUS_ADDRESS") {
        if !address.trim().is_empty() {
            return Ok(address);
        }
    }
    match lookup_bus_address() {
        Ok(address) => Ok(address),
        Err(_) => {
            // The session bus connection may itself be stale; reconnect once.
            *lock_session_cache() = None;
            lookup_bus_address()
        }
    }
}

fn lookup_bus_address() -> Result<String, HelperError> {
    let session = session_bus_connection()?;
    let reply = session
        .call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.a11y.Bus"),
            "GetAddress",
            &(),
        )
        .map_err(|error| {
            HelperError::new(
                "ax_unavailable",
                format!("AT-SPI bus address lookup failed (is at-spi2-core running?): {error}"),
            )
        })?;
    reply.body().deserialize::<String>().map_err(|error| {
        HelperError::new(
            "ax_unavailable",
            format!("AT-SPI bus address could not be decoded: {error}"),
        )
    })
}

fn session_bus_connection() -> Result<Connection, HelperError> {
    {
        let guard = lock_session_cache();
        if let Some(conn) = guard.as_ref() {
            if !conn.is_closed() {
                return Ok(conn.clone());
            }
        }
    }
    let conn = Connection::session().map_err(|error| {
        HelperError::new(
            "ax_unavailable",
            format!("Cannot connect to the session D-Bus for AT-SPI: {error}"),
        )
    })?;
    let mut guard = lock_session_cache();
    if let Some(existing) = guard.as_ref() {
        if !existing.is_closed() {
            return Ok(existing.clone());
        }
    }
    *guard = Some(conn.clone());
    Ok(conn)
}

fn build_connection(address: &str) -> Result<Connection, HelperError> {
    let builder = Builder::address(address).map_err(|error| {
        HelperError::new(
            "ax_unavailable",
            format!("Invalid AT-SPI bus address: {error}"),
        )
    })?;
    builder.build().map_err(|error| {
        HelperError::new(
            "ax_unavailable",
            format!("Cannot connect to the AT-SPI accessibility bus: {error}"),
        )
    })
}

pub fn read_ax_tree(
    frontmost: Option<&Value>,
    app_selector: Option<&str>,
    max_elements: usize,
    max_depth: usize,
) -> Result<(AxTree, HashMap<String, LinuxAxTarget>), HelperError> {
    with_readonly_bus(|conn| {
        read_ax_tree_with_conn(conn, frontmost, app_selector, max_elements, max_depth)
    })
}

fn read_ax_tree_with_conn(
    conn: &Connection,
    frontmost: Option<&Value>,
    app_selector: Option<&str>,
    max_elements: usize,
    max_depth: usize,
) -> Result<(AxTree, HashMap<String, LinuxAxTarget>), HelperError> {
    let applications = get_children(conn, REGISTRY_DEST, ROOT_PATH).map_err(|error| {
        HelperError::new(
            "ax_unavailable",
            format!("AT-SPI registry unavailable: {error}"),
        )
    })?;
    if applications.is_empty() {
        return Err(HelperError::new(
            "ax_unavailable",
            "AT-SPI registry reports no accessible applications",
        ));
    }
    let front_name = frontmost
        .and_then(|value| value.get("app").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let front_pid = frontmost
        .and_then(|value| value.get("pid").and_then(Value::as_i64))
        .unwrap_or(0);
    // Resolve application names lazily and cache them so the selector pass and
    // the fallback pass do not query the same application twice, without
    // adding extra queries for applications after the first match.
    let mut app_names: Vec<Option<String>> = vec![None; applications.len()];
    let mut chosen: Option<(String, String, String)> = None;
    let selector = app_selector.map(str::trim).filter(|s| !s.is_empty());
    for index in 0..applications.len() {
        let name = app_name_cached(conn, &applications, &mut app_names, index);
        let (service_raw, path) = &applications[index];
        let service = if service_raw.is_empty() {
            REGISTRY_DEST.to_string()
        } else {
            service_raw.clone()
        };
        if let Some(selector) = selector {
            let name_lower = name.to_ascii_lowercase();
            let sel_lower = selector.to_ascii_lowercase();
            if !name_lower.is_empty()
                && (name_lower == sel_lower
                    || name_lower.contains(&sel_lower)
                    || sel_lower.contains(&name_lower))
            {
                chosen = Some((service, path.as_str().to_string(), name));
                break;
            }
        } else if !front_name.is_empty()
            && !name.is_empty()
            && (name.eq_ignore_ascii_case(&front_name)
                || name
                    .to_ascii_lowercase()
                    .contains(&front_name.to_ascii_lowercase())
                || front_name
                    .to_ascii_lowercase()
                    .contains(&name.to_ascii_lowercase()))
        {
            chosen = Some((service, path.as_str().to_string(), name));
            break;
        }
    }
    if chosen.is_none() && selector.is_none() {
        for index in 0..applications.len() {
            let name = app_name_cached(conn, &applications, &mut app_names, index);
            if !name.is_empty() {
                let (service_raw, path) = &applications[index];
                let service = if service_raw.is_empty() {
                    REGISTRY_DEST.to_string()
                } else {
                    service_raw.clone()
                };
                chosen = Some((service, path.as_str().to_string(), name));
                break;
            }
        }
    }
    let Some((app_service, app_path, app_name)) = chosen else {
        return Err(if let Some(selector) = selector {
            HelperError::new(
                "app_not_found",
                format!("No AT-SPI accessible application matched selector: {selector}"),
            )
        } else {
            HelperError::new(
                "ax_unavailable",
                "No AT-SPI accessible application was found",
            )
        });
    };

    // Prefer the application's frame/window element as the tree root, matching
    // macOS (window root + windowTitle) and Windows (top-level window root).
    let mut root_service = app_service.clone();
    let mut root_path = app_path.clone();
    let mut window_title = String::new();
    let mut root_parent_service = app_service.clone();
    let mut root_parent_path = app_path.clone();
    let mut root_child_index = -1i32;
    if let Ok(app_children) = get_children(conn, &app_service, &app_path) {
        for (index, (child_service, child_path)) in app_children.iter().enumerate() {
            let service = if child_service.is_empty() {
                app_service.clone()
            } else {
                child_service.clone()
            };
            let role = get_role_name(conn, &service, child_path.as_str()).unwrap_or_default();
            let role = map_role(&role);
            if matches!(role.as_str(), "window" | "dialog" | "alert") {
                window_title = get_name(conn, &service, child_path.as_str()).unwrap_or_default();
                root_service = service;
                root_path = child_path.as_str().to_string();
                root_parent_service = app_service.clone();
                root_parent_path = app_path.clone();
                root_child_index = index as i32;
                break;
            }
        }
    }

    let mut context = LinuxAxContext {
        conn,
        max_elements,
        max_depth,
        visited: 0,
        truncated: false,
        next_id: 0,
        targets: HashMap::new(),
        lines: Vec::new(),
    };
    walk_atspi(
        &mut context,
        &root_service,
        &root_path,
        &root_parent_service,
        &root_parent_path,
        root_child_index,
        0,
        false,
    );
    let actionable_count = context.targets.len();
    let lines = context.lines.iter().map(ax_line).collect();
    let tree = AxTree {
        app: json!({"app": app_name, "bundleId": app_name, "pid": front_pid}),
        window_title,
        lines,
        element_count: context.lines.len(),
        actionable_count,
        truncated: context.truncated,
    };
    Ok((tree, context.targets))
}

fn app_name_cached(
    conn: &Connection,
    applications: &[(String, OwnedObjectPath)],
    cache: &mut [Option<String>],
    index: usize,
) -> String {
    if let Some(name) = cache.get(index).and_then(|entry| entry.as_ref()) {
        return name.clone();
    }
    let (service_raw, path) = &applications[index];
    let service = if service_raw.is_empty() {
        REGISTRY_DEST
    } else {
        service_raw.as_str()
    };
    let name = get_name(conn, service, path.as_str()).unwrap_or_default();
    if let Some(slot) = cache.get_mut(index) {
        *slot = Some(name.clone());
    }
    name
}

pub fn invoke(targets: &HashMap<String, LinuxAxTarget>, id: &str) -> Result<String, HelperError> {
    let target = target(targets, id)?;
    let conn = connect_a11y_bus()?;
    let reply = call(
        &conn,
        &target.service,
        &target.path,
        ACTION,
        "DoAction",
        &(0i32,),
    )
    .map_err(|error| {
        HelperError::new(
            "action_failed",
            format!("AT-SPI Action.DoAction failed: {error}"),
        )
    })?;
    require_action_reply(&reply, "AT-SPI Action.DoAction")?;
    Ok(format!("{} [{}] with AT-SPI action", target.role, id))
}

pub fn select(targets: &HashMap<String, LinuxAxTarget>, id: &str) -> Result<String, HelperError> {
    let target = target(targets, id)?;
    if target.child_index < 0 {
        return Err(HelperError::new(
            "unsupported_action",
            format!(
                "{} [{}] has no parent selection container; use invoke instead",
                target.role, id
            ),
        ));
    }
    let conn = connect_a11y_bus()?;
    let reply = call(
        &conn,
        &target.parent_service,
        &target.parent_path,
        SELECTION,
        "SelectChild",
        &(target.child_index,),
    )
    .map_err(|error| {
        HelperError::new(
            "unsupported_action",
            format!("AT-SPI Selection.SelectChild failed: {error}"),
        )
    })?;
    require_action_reply(&reply, "AT-SPI Selection.SelectChild")?;
    Ok(format!("{} [{}]", target.role, id))
}

pub fn list_actions(
    targets: &HashMap<String, LinuxAxTarget>,
    id: &str,
) -> Result<Vec<String>, HelperError> {
    let target = target(targets, id)?;
    with_readonly_bus(|conn| get_action_names(conn, &target.service, &target.path))
}

pub fn perform_action(
    targets: &HashMap<String, LinuxAxTarget>,
    id: &str,
    action: &str,
) -> Result<String, HelperError> {
    let target = target(targets, id)?;
    let conn = connect_a11y_bus()?;
    let actions = get_action_names(&conn, &target.service, &target.path)?;
    let index = actions
        .iter()
        .position(|name| name.eq_ignore_ascii_case(action))
        .ok_or_else(|| {
            HelperError::new(
                "unsupported_action",
                format!(
                    "{} [{}] does not advertise `{action}`; available: {}",
                    target.role,
                    id,
                    if actions.is_empty() {
                        "(none)".to_string()
                    } else {
                        actions.join(", ")
                    }
                ),
            )
        })?;
    let reply = call(
        &conn,
        &target.service,
        &target.path,
        ACTION,
        "DoAction",
        &(index as i32,),
    )
    .map_err(|error| {
        HelperError::new(
            "action_failed",
            format!("AT-SPI Action.DoAction failed: {error}"),
        )
    })?;
    require_action_reply(&reply, &format!("AT-SPI Action.DoAction({action})"))?;
    Ok(format!("{} [{}] with AT-SPI {action}", target.role, id))
}

pub fn set_value(
    targets: &HashMap<String, LinuxAxTarget>,
    id: &str,
    text: &str,
) -> Result<String, HelperError> {
    let target = target(targets, id)?;
    let conn = connect_a11y_bus()?;
    let reply = call(
        &conn,
        &target.service,
        &target.path,
        "org.a11y.atspi.EditableText",
        "SetTextContents",
        &(text,),
    )
    .map_err(|error| {
        HelperError::new(
            "unsupported_action",
            format!("AT-SPI EditableText.SetTextContents failed: {error}"),
        )
    })?;
    require_action_reply(&reply, "AT-SPI EditableText.SetTextContents")?;
    Ok(format!("{} [{}] with AT-SPI EditableText", target.role, id))
}

pub fn select_text(
    targets: &HashMap<String, LinuxAxTarget>,
    id: &str,
    needle: &str,
    prefix: Option<&str>,
    suffix: Option<&str>,
    selection_type: &str,
) -> Result<String, HelperError> {
    let target = target(targets, id)?;
    let conn = connect_a11y_bus()?;
    let full = text_content(&conn, &target.service, &target.path).ok_or_else(|| {
        HelperError::new(
            "unsupported_action",
            format!("{} [{}] exposes no readable Text content", target.role, id),
        )
    })?;
    let (start_byte, end_byte) =
        find_text_occurrence(&full, needle, prefix, suffix).ok_or_else(|| {
            HelperError::new(
                "text_not_found",
                format!("Text `{needle}` was not found in element [{id}]"),
            )
        })?;
    let start_char = full[..start_byte].chars().count() as i32;
    let end_char = full[..end_byte].chars().count() as i32;
    match selection_type {
        "cursor_before" => {
            let reply = call(
                &conn,
                &target.service,
                &target.path,
                TEXT,
                "SetCaretOffset",
                &(start_char,),
            )
            .map_err(|error| {
                HelperError::new(
                    "action_failed",
                    format!("AT-SPI Text.SetCaretOffset failed: {error}"),
                )
            })?;
            check_optional_bool_reply(&reply, "AT-SPI Text.SetCaretOffset")?;
        }
        "cursor_after" => {
            let reply = call(
                &conn,
                &target.service,
                &target.path,
                TEXT,
                "SetCaretOffset",
                &(end_char,),
            )
            .map_err(|error| {
                HelperError::new(
                    "action_failed",
                    format!("AT-SPI Text.SetCaretOffset failed: {error}"),
                )
            })?;
            check_optional_bool_reply(&reply, "AT-SPI Text.SetCaretOffset")?;
        }
        _ => {
            let reply = call(
                &conn,
                &target.service,
                &target.path,
                TEXT,
                "SetSelection",
                &(0i32, start_char, end_char),
            )
            .map_err(|error| {
                HelperError::new(
                    "action_failed",
                    format!("AT-SPI Text.SetSelection failed: {error}"),
                )
            })?;
            check_optional_bool_reply(&reply, "AT-SPI Text.SetSelection")?;
        }
    }
    Ok(format!("{} [{}] text selection", target.role, id))
}

fn require_action_reply(reply: &zbus::Message, what: &str) -> Result<(), HelperError> {
    let accepted: bool = reply.body().deserialize().map_err(|error| {
        HelperError::new(
            "action_failed",
            format!("{what} reply could not be decoded: {error}"),
        )
    })?;
    action_bool_result(accepted, what)
}

/// Some AT-SPI implementations return a boolean for selection/caret calls and
/// others return an empty body; reject an explicit false, accept the rest.
fn check_optional_bool_reply(reply: &zbus::Message, what: &str) -> Result<(), HelperError> {
    match reply.body().deserialize::<bool>() {
        Ok(accepted) => action_bool_result(accepted, what),
        Err(_) => Ok(()),
    }
}

fn action_bool_result(accepted: bool, what: &str) -> Result<(), HelperError> {
    if accepted {
        Ok(())
    } else {
        Err(HelperError::new(
            "action_failed",
            format!("{what} returned false: the application rejected the action"),
        ))
    }
}

fn get_action_names(
    conn: &Connection,
    service: &str,
    path: &str,
) -> Result<Vec<String>, HelperError> {
    let reply = call(conn, service, path, ACTION, "GetActions", &()).map_err(|error| {
        HelperError::new(
            "unsupported_action",
            format!("AT-SPI Action.GetActions failed: {error}"),
        )
    })?;
    let actions = reply
        .body()
        .deserialize::<Vec<(String, String, String)>>()
        .map_err(|error| {
            HelperError::new(
                "ax_unavailable",
                format!("AT-SPI Action.GetActions could not be decoded: {error}"),
            )
        })?;
    Ok(actions.into_iter().map(|(name, _, _)| name).collect())
}

fn find_text_occurrence(
    haystack: &str,
    needle: &str,
    prefix: Option<&str>,
    suffix: Option<&str>,
) -> Option<(usize, usize)> {
    let mut offset = 0usize;
    while let Some(found) = haystack[offset..].find(needle) {
        let start = offset + found;
        let end = start + needle.len();
        let prefix_ok = prefix.is_none_or(|value| haystack[..start].ends_with(value));
        let suffix_ok = suffix.is_none_or(|value| haystack[end..].starts_with(value));
        if prefix_ok && suffix_ok {
            return Some((start, end));
        }
        offset = start
            + haystack[start..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
        if offset >= haystack.len() {
            break;
        }
    }
    None
}

fn target<'a>(
    targets: &'a HashMap<String, LinuxAxTarget>,
    id: &str,
) -> Result<&'a LinuxAxTarget, HelperError> {
    targets.get(id).ok_or_else(|| {
        HelperError::new(
            "unknown_element",
            format!(
                "Element id {id} is not in the latest accessibility tree. Call action=tree first."
            ),
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn walk_atspi(
    ctx: &mut LinuxAxContext<'_>,
    service: &str,
    path: &str,
    parent_service: &str,
    parent_path: &str,
    child_index: i32,
    depth: usize,
    parent_has_selection: bool,
) {
    if ctx.visited >= ctx.max_elements {
        ctx.truncated = true;
        return;
    }
    ctx.visited += 1;
    if depth > ctx.max_depth {
        ctx.truncated = true;
        return;
    }
    // Prefer one Properties.GetAll call for Name/Description/RoleName/
    // Interfaces/State; older or partial AT-SPI services fall back to the
    // individual method calls only for the fields the batch does not carry.
    let batch = get_all_properties(ctx.conn, service, path)
        .ok()
        .map(|values| parse_accessible_properties(&values));
    let raw_role = batch
        .as_ref()
        .and_then(|props| props.role_name.clone())
        .or_else(|| get_role_name(ctx.conn, service, path).ok())
        .unwrap_or_default();
    let role = map_role(&raw_role);
    let name = batch
        .as_ref()
        .and_then(|props| props.name.clone())
        .or_else(|| get_name(ctx.conn, service, path).ok())
        .unwrap_or_default();
    let description = batch
        .as_ref()
        .and_then(|props| props.description.clone())
        .or_else(|| get_description(ctx.conn, service, path).ok())
        .unwrap_or_default();
    let interfaces = batch
        .as_ref()
        .and_then(|props| props.interfaces.clone())
        .or_else(|| get_interfaces(ctx.conn, service, path).ok())
        .unwrap_or_default();
    let states = batch
        .as_ref()
        .and_then(|props| props.states.clone())
        .or_else(|| get_state(ctx.conn, service, path).ok())
        .unwrap_or_default();
    let focused = has_state(&states, STATE_FOCUSED);
    let selected = has_state(&states, STATE_SELECTED);
    let selectable_state = has_state(&states, STATE_SELECTABLE);
    let showing = states.is_empty() || has_state(&states, STATE_SHOWING);
    let enabled = states.is_empty() || has_state(&states, STATE_ENABLED);
    let iface = |suffix: &str| interfaces.iter().any(|i| i.ends_with(suffix));
    let has_action = if iface(".Action") {
        has_actions(ctx.conn, service, path)
    } else {
        false
    };
    let selectable = selectable_state
        || (parent_has_selection
            && matches!(
                role.as_str(),
                "row" | "cell" | "tab" | "menuitem" | "listitem" | "treeitem" | "option"
            ));
    let actionable = has_action || selectable;
    let mut node = AxNode::new(depth, role.clone());
    if matches!(role.as_str(), "text" | "textfield") {
        let value = if iface(".Text") {
            tree_text_content(ctx.conn, service, path)
        } else {
            None
        };
        node.value = value.or_else(|| {
            if name.trim().is_empty() {
                None
            } else {
                Some(name.clone())
            }
        });
    } else if !name.trim().is_empty() {
        node.title = Some(name.clone());
    }
    if !description.trim().is_empty() && description != name {
        node.description = Some(description);
    }
    node.focused = focused;
    node.selected = selected;
    node.enabled = enabled;
    let transparent = matches!(role.as_str(), "group" | "scrollarea" | "panel")
        && node.title.is_none()
        && node.value.is_none()
        && node.description.is_none()
        && !actionable
        && !focused
        && !selected;
    let printed = showing && !transparent;
    if !showing {
        ctx.truncated = false;
    }
    if printed {
        if actionable {
            let id = ctx.next_id.to_string();
            ctx.next_id += 1;
            node.id = Some(id.clone());
            ctx.targets.insert(
                id,
                LinuxAxTarget {
                    service: service.to_string(),
                    path: path.to_string(),
                    parent_service: parent_service.to_string(),
                    parent_path: parent_path.to_string(),
                    child_index,
                    role: role.clone(),
                },
            );
        }
        ctx.lines.push(node);
    }
    if depth >= ctx.max_depth {
        return;
    }
    let children = match get_children(ctx.conn, service, path) {
        Ok(children) if !children.is_empty() => children,
        _ => return,
    };
    let child_depth = depth + usize::from(printed);
    let child_parent_has_selection = iface(".Selection");
    for (index, (child_service, child_path)) in children.iter().enumerate() {
        if ctx.visited >= ctx.max_elements {
            ctx.truncated = true;
            break;
        }
        let child_service = if child_service.is_empty() {
            service.to_string()
        } else {
            child_service.clone()
        };
        walk_atspi(
            ctx,
            &child_service,
            child_path.as_str(),
            service,
            path,
            index as i32,
            child_depth,
            child_parent_has_selection,
        );
    }
}

fn call(
    conn: &Connection,
    service: &str,
    path: &str,
    iface: &str,
    method: &str,
    body: &(impl serde::Serialize + DynamicType),
) -> Result<zbus::Message, zbus::Error> {
    conn.call_method(Some(service), path, Some(iface), method, body)
}

fn get_children(
    conn: &Connection,
    service: &str,
    path: &str,
) -> Result<Vec<(String, OwnedObjectPath)>, zbus::Error> {
    let reply = call(conn, service, path, ACCESSIBLE, "GetChildren", &())?;
    reply.body().deserialize::<Vec<(String, OwnedObjectPath)>>()
}

fn get_all_properties(
    conn: &Connection,
    service: &str,
    path: &str,
) -> Result<HashMap<String, OwnedValue>, zbus::Error> {
    let reply = call(conn, service, path, PROPERTIES, "GetAll", &(ACCESSIBLE,))?;
    reply.body().deserialize::<HashMap<String, OwnedValue>>()
}

fn get_interfaces(
    conn: &Connection,
    service: &str,
    path: &str,
) -> Result<Vec<String>, zbus::Error> {
    let reply = call(conn, service, path, ACCESSIBLE, "GetInterfaces", &())?;
    reply.body().deserialize::<Vec<String>>()
}

/// Read one AT-SPI Accessible string property.
///
/// AT-SPI2 exposes `Name` and `Description` as D-Bus properties, not as
/// `GetName`/`GetDescription` methods (at-spi2-core returns `UnknownMethod`
/// for the method form). `Properties.Get` returns a variant, decoded here to
/// its string value.
fn get_accessible_string_property(
    conn: &Connection,
    service: &str,
    path: &str,
    property: &str,
) -> Result<String, zbus::Error> {
    let reply = call(
        conn,
        service,
        path,
        PROPERTIES,
        "Get",
        &(ACCESSIBLE, property),
    )?;
    let value = reply.body().deserialize::<OwnedValue>()?;
    value_as_string(&value).ok_or_else(|| {
        zbus::Error::Variant(zbus::zvariant::Error::Message(format!(
            "AT-SPI property {property} is not a string"
        )))
    })
}

fn get_name(conn: &Connection, service: &str, path: &str) -> Result<String, zbus::Error> {
    get_accessible_string_property(conn, service, path, "Name")
}

fn get_description(conn: &Connection, service: &str, path: &str) -> Result<String, zbus::Error> {
    get_accessible_string_property(conn, service, path, "Description")
}

fn get_role_name(conn: &Connection, service: &str, path: &str) -> Result<String, zbus::Error> {
    let reply = call(conn, service, path, ACCESSIBLE, "GetRoleName", &())?;
    reply.body().deserialize::<String>()
}

fn get_state(conn: &Connection, service: &str, path: &str) -> Result<Vec<u32>, zbus::Error> {
    let reply = call(conn, service, path, ACCESSIBLE, "GetState", &())?;
    reply.body().deserialize::<Vec<u32>>()
}

fn text_content(conn: &Connection, service: &str, path: &str) -> Option<String> {
    let reply = call(conn, service, path, TEXT, "GetText", &(0i32, -1i32)).ok()?;
    reply
        .body()
        .deserialize::<String>()
        .ok()
        .filter(|text| !text.is_empty())
}

fn text_selection(conn: &Connection, service: &str, path: &str) -> Option<(i32, i32)> {
    let count = call(conn, service, path, TEXT, "GetNSelections", &())
        .ok()
        .and_then(|reply| reply.body().deserialize::<i32>().ok())?;
    if count <= 0 {
        return None;
    }
    call(conn, service, path, TEXT, "GetSelection", &(0i32,))
        .ok()
        .and_then(|reply| reply.body().deserialize::<(i32, i32)>().ok())
}

fn text_caret(conn: &Connection, service: &str, path: &str) -> Option<i32> {
    call(conn, service, path, TEXT, "GetCaretOffset", &())
        .ok()
        .and_then(|reply| reply.body().deserialize::<i32>().ok())
}

/// Text value used when listing a tree node. Large documents are read as one
/// bounded slice prioritized around the active selection (or caret viewport)
/// and carry an explicit truncation marker; small documents keep the original
/// `GetText(0, -1)` path.
fn tree_text_content(conn: &Connection, service: &str, path: &str) -> Option<String> {
    let count = call(conn, service, path, TEXT, "GetCharacterCount", &())
        .ok()
        .and_then(|reply| reply.body().deserialize::<i32>().ok());
    match count {
        Some(count) if count > MAX_TREE_TEXT_CHARS => {
            let selection = text_selection(conn, service, path);
            let caret = text_caret(conn, service, path);
            let (start, end, _) = text_window_bounds(count, MAX_TREE_TEXT_CHARS, selection, caret);
            let end_arg = if end >= count { -1 } else { end };
            let reply = call(conn, service, path, TEXT, "GetText", &(start, end_arg)).ok()?;
            let mut text = reply.body().deserialize::<String>().ok()?;
            if text.is_empty() {
                return None;
            }
            if start > 0 {
                text.insert_str(0, "… ");
            }
            text.push_str(&format!(
                "… [truncated: showing {start}..{end} of {count} chars]"
            ));
            Some(text)
        }
        _ => text_content(conn, service, path),
    }
}

fn has_actions(conn: &Connection, service: &str, path: &str) -> bool {
    if let Ok(reply) = call(conn, service, path, ACTION, "GetActions", &()) {
        if let Ok(actions) = reply.body().deserialize::<Vec<(String, String, String)>>() {
            if !actions.is_empty() {
                return true;
            }
        }
    }
    if let Ok(reply) = call(conn, service, path, ACTION, "GetNActions", &()) {
        if let Ok(count) = reply.body().deserialize::<i32>() {
            return count > 0;
        }
    }
    false
}

fn has_state(states: &[u32], index: u32) -> bool {
    let word = states.get((index / 32) as usize).copied().unwrap_or(0);
    (word & (1u32 << (index % 32))) != 0
}

fn map_role(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "application" => "application",
        "frame" | "window" => "window",
        "dialog" => "dialog",
        "alert" => "alert",
        "push button" | "button" | "toggle button" | "push_button" => "button",
        "label" | "static" | "static text" => "text",
        "text" => "textfield",
        "entry" | "password text" => "textfield",
        "check box" | "checkbox" => "checkbox",
        "radio button" | "radio" => "radio",
        "combo box" | "combobox" => "combobox",
        "list" => "list",
        "list item" | "list_item" => "row",
        "tree" | "tree table" => "outline",
        "tree item" | "tree_item" => "row",
        "table" | "table cell" | "table_cell" => "cell",
        "menu" => "menu",
        "menu bar" => "menubar",
        "menu item" | "menu_item" => "menuitem",
        "check menu item" | "radio menu item" => "menuitem",
        "page tab" | "page tab list" => "tab",
        "panel" | "filler" | "viewport" | "layered pane" | "glass pane" => "group",
        "scroll pane" => "scrollarea",
        "tool bar" => "toolbar",
        "status bar" => "statusbar",
        "icon" | "image" => "image",
        "link" => "link",
        "slider" => "slider",
        "spin button" => "spinner",
        "progress bar" => "progressbar",
        "separator" => "separator",
        "tool tip" => "tooltip",
        "heading" => "heading",
        other => {
            if other.is_empty() {
                return "element".to_string();
            }
            return other.replace(' ', "_");
        }
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_false_atspi_action_replies() {
        assert!(action_bool_result(true, "DoAction").is_ok());
        let error = action_bool_result(false, "DoAction").unwrap_err();
        assert_eq!(error.code, "action_failed");
        assert!(error.message.contains("DoAction"));
        assert!(error.message.contains("returned false"));
    }

    #[test]
    fn maps_atspi_roles() {
        assert_eq!(map_role("Push Button"), "button");
        assert_eq!(map_role("Text"), "textfield");
        assert_eq!(map_role(""), "element");
    }

    #[test]
    fn finds_text_occurrence_with_prefix_and_suffix() {
        let haystack = "alpha beta alpha gamma alpha";
        assert_eq!(
            find_text_occurrence(haystack, "alpha", None, None),
            Some((0, 5))
        );
        assert_eq!(
            find_text_occurrence(haystack, "alpha", Some(" "), Some(" gamma")),
            Some((11, 16))
        );
    }

    #[test]
    fn parses_dbus_properties_get_all_map() {
        let mut values = HashMap::<String, OwnedValue>::new();
        values.insert(
            "Name".into(),
            OwnedValue::try_from(ZValue::from("Save")).unwrap(),
        );
        values.insert(
            "Description".into(),
            OwnedValue::try_from(ZValue::from("Save the file")).unwrap(),
        );
        values.insert(
            "RoleName".into(),
            OwnedValue::try_from(ZValue::from("push button")).unwrap(),
        );
        values.insert(
            "Interfaces".into(),
            OwnedValue::try_from(ZValue::from(vec!["org.a11y.atspi.Action".to_string()])).unwrap(),
        );
        values.insert(
            "State".into(),
            OwnedValue::try_from(ZValue::from(vec![0u32, 1u32 << 12])).unwrap(),
        );
        values.insert(
            "Unrelated".into(),
            OwnedValue::try_from(ZValue::from(7i32)).unwrap(),
        );
        let parsed = parse_accessible_properties(&values);
        assert_eq!(parsed.name.as_deref(), Some("Save"));
        assert_eq!(parsed.description.as_deref(), Some("Save the file"));
        assert_eq!(parsed.role_name.as_deref(), Some("push button"));
        assert_eq!(
            parsed.interfaces.as_deref(),
            Some(&["org.a11y.atspi.Action".to_string()][..])
        );
        assert_eq!(parsed.states.as_deref(), Some(&[0u32, 1u32 << 12][..]));

        // A value read through `Properties.Get` may arrive wrapped in an
        // outer variant; it must decode to the same string as a flat value.
        let wrapped = OwnedValue::try_from(ZValue::Value(Box::new(ZValue::from("Name")))).unwrap();
        assert_eq!(value_as_string(&wrapped).as_deref(), Some("Name"));

        // A malformed property leaves only that field absent so the caller can
        // fall back per-field without retrying the whole batch.
        let mut malformed = HashMap::<String, OwnedValue>::new();
        malformed.insert(
            "Name".into(),
            OwnedValue::try_from(ZValue::from("OK")).unwrap(),
        );
        malformed.insert(
            "State".into(),
            OwnedValue::try_from(ZValue::from("bad")).unwrap(),
        );
        let parsed = parse_accessible_properties(&malformed);
        assert_eq!(parsed.name.as_deref(), Some("OK"));
        assert!(parsed.states.is_none());
    }

    #[test]
    fn retries_only_transport_or_unavailable_errors_on_a_fresh_bus() {
        assert!(should_retry_on_fresh_connection(true, "action_failed"));
        assert!(should_retry_on_fresh_connection(false, "ax_unavailable"));
        assert!(!should_retry_on_fresh_connection(false, "text_not_found"));
    }

    #[test]
    fn text_window_prefers_selection_then_caret_and_marks_truncation() {
        assert_eq!(text_window_bounds(100, 200, None, None), (0, 100, false));
        assert_eq!(
            text_window_bounds(10_000, 1000, Some((4000, 4008)), None),
            (3500, 4500, true)
        );
        assert_eq!(
            text_window_bounds(10_000, 1000, Some((9950, 9990)), None),
            (9000, 10_000, true)
        );
        // Selection longer than the window starts at the selection start.
        assert_eq!(
            text_window_bounds(10_000, 100, Some((500, 900)), None),
            (500, 600, true)
        );
        // No selection: read around the caret viewport.
        assert_eq!(
            text_window_bounds(10_000, 1000, None, Some(6000)),
            (5750, 6750, true)
        );
        assert_eq!(
            text_window_bounds(10_000, 1000, None, Some(0)),
            (0, 1000, true)
        );
    }
}

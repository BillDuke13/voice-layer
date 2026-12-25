//! Linux AT-SPI2 semantic focus discovery, selection reading, and editable text insertion.

use std::time::Duration;

use atspi::proxy::accessible::AccessibleProxy;
use atspi::proxy::editable_text::EditableTextProxy;
use atspi::proxy::text::TextProxy;
use atspi::{AccessibilityConnection, Interface, State};
use tracing::debug;
use voicelayer_core::FocusedAppContext;

use crate::HostError;
use crate::terminal::is_terminal_app;

const ATSPI_PROBE_TIMEOUT: Duration = Duration::from_millis(800);
const MAX_TREE_DEPTH: usize = 10;
const MAX_NODES_VISITED: usize = 256;

/// Probe whether the AT-SPI2 accessibility bus is reachable in this session.
pub async fn probe_atspi_available() -> bool {
    tokio::time::timeout(ATSPI_PROBE_TIMEOUT, AccessibilityConnection::new())
        .await
        .ok()
        .and_then(Result::ok)
        .is_some()
}

struct FocusedNode {
    conn: AccessibilityConnection,
    bus_name: String,
    object_path: String,
    context: FocusedAppContext,
    editable_text_iface: bool,
    text_iface: bool,
}

/// Inspect the currently focused accessible element (application, editability, active selection).
pub async fn focused_context() -> Result<FocusedAppContext, HostError> {
    let node = find_focused_node().await?;
    Ok(node.context)
}

/// Insert `text` directly into the currently focused AT-SPI2 `EditableText` object.
///
/// Replaces any active text selection first; otherwise inserts at the caret offset.
pub async fn insert_editable_text(text: &str) -> Result<FocusedAppContext, HostError> {
    let node = find_focused_node().await?;
    if !node.editable_text_iface {
        return Err(HostError::Atspi(
            "focused element does not expose org.a11y.atspi.EditableText".to_owned(),
        ));
    }

    let zbus_conn = node.conn.connection();
    let editable = EditableTextProxy::builder(zbus_conn)
        .destination(node.bus_name.clone())
        .map_err(|e| HostError::Atspi(e.to_string()))?
        .path(node.object_path.clone())
        .map_err(|e| HostError::Atspi(e.to_string()))?
        .build()
        .await
        .map_err(|e| HostError::Atspi(e.to_string()))?;

    let mut insert_pos: i32 = 0;
    let mut replaced_selection = false;
    if node.text_iface
        && let Ok(text_proxy) = TextProxy::builder(zbus_conn)
            .destination(node.bus_name.clone())
            .and_then(|b| b.path(node.object_path.clone()))
        && let Ok(text_proxy) = text_proxy.build().await
    {
        if let Ok(n_sel) = text_proxy.get_n_selections().await
            && n_sel > 0
            && let Ok((start, end)) = text_proxy.get_selection(0).await
            && end > start
        {
            let _ = editable.delete_text(start, end).await;
            insert_pos = start;
            replaced_selection = true;
        }
        if !replaced_selection
            && let Ok(caret) = text_proxy.caret_offset().await
            && caret >= 0
        {
            insert_pos = caret;
        }
    }

    let char_len = i32::try_from(text.chars().count()).unwrap_or(i32::MAX);
    let ok = editable
        .insert_text(insert_pos, text, char_len)
        .await
        .map_err(|e| HostError::Atspi(format!("EditableText.InsertText failed: {e}")))?;

    if !ok {
        return Err(HostError::Atspi(
            "EditableText.InsertText returned false".to_owned(),
        ));
    }

    Ok(node.context)
}

async fn find_focused_node() -> Result<FocusedNode, HostError> {
    let conn = tokio::time::timeout(ATSPI_PROBE_TIMEOUT, AccessibilityConnection::new())
        .await
        .map_err(|_| HostError::Atspi("timed out connecting to AT-SPI2 bus".to_owned()))?
        .map_err(|e| HostError::Atspi(format!("AT-SPI2 connection unavailable: {e}")))?;

    let root = conn
        .root_accessible_on_registry()
        .await
        .map_err(|e| HostError::Atspi(format!("AT-SPI2 registry root failed: {e}")))?;

    let apps = root
        .get_children()
        .await
        .map_err(|e| HostError::Atspi(format!("AT-SPI2 get_children failed: {e}")))?;

    let zbus_conn = conn.connection();
    let mut visited = 0usize;

    for app_ref in apps {
        if app_ref.is_null() {
            continue;
        }
        let Some(app_bus) = app_ref.name_as_str().map(str::to_owned) else {
            continue;
        };
        let app_path = app_ref.path_as_str().to_owned();
        let Ok(app_builder) = AccessibleProxy::builder(zbus_conn)
            .destination(app_bus.clone())
            .and_then(|b| b.path(app_path.clone()))
        else {
            continue;
        };
        let Ok(app_proxy) = app_builder.build().await else {
            continue;
        };
        let app_name = app_proxy.name().await.ok().filter(|s| !s.is_empty());

        // Inspect top-level windows of this application; prioritize active windows.
        let Ok(windows) = app_proxy.get_children().await else {
            continue;
        };
        for win_ref in windows {
            if win_ref.is_null() || visited >= MAX_NODES_VISITED {
                continue;
            }
            let Some(win_bus) = win_ref.name_as_str().map(str::to_owned) else {
                continue;
            };
            let win_path = win_ref.path_as_str().to_owned();
            let Ok(win_builder) = AccessibleProxy::builder(zbus_conn)
                .destination(win_bus.clone())
                .and_then(|b| b.path(win_path.clone()))
            else {
                continue;
            };
            let Ok(win_proxy) = win_builder.build().await else {
                continue;
            };
            let Ok(win_states) = win_proxy.get_state().await else {
                continue;
            };
            if !win_states.contains(State::Active) && !win_states.contains(State::Focused) {
                continue;
            }
            let window_title = win_proxy.name().await.ok().filter(|s| !s.is_empty());
            let mut stack = vec![(win_bus, win_path, 0usize)];

            while let Some((bus, path, depth)) = stack.pop() {
                if visited >= MAX_NODES_VISITED || depth > MAX_TREE_DEPTH {
                    break;
                }
                visited += 1;

                let Ok(builder) = AccessibleProxy::builder(zbus_conn)
                    .destination(bus.clone())
                    .and_then(|b| b.path(path.clone()))
                else {
                    continue;
                };
                let Ok(proxy) = builder.build().await else {
                    continue;
                };
                let Ok(states) = proxy.get_state().await else {
                    continue;
                };
                if states.contains(State::Focused) {
                    let ifaces = proxy.get_interfaces().await.unwrap_or_default();
                    let editable_iface = ifaces.contains(Interface::EditableText);
                    let text_iface = ifaces.contains(Interface::Text);
                    let editable = editable_iface || states.contains(State::Editable);
                    let selected_text = if text_iface {
                        read_selection_from_node(&conn, &bus, &path).await
                    } else {
                        None
                    };
                    let app_id = proxy
                        .get_attributes()
                        .await
                        .ok()
                        .and_then(|attrs| attrs.get("toolkit").cloned());
                    let is_term = is_terminal_app(
                        app_id.as_deref(),
                        app_name.as_deref(),
                        window_title.as_deref(),
                    );
                    debug!(
                        app = ?app_name,
                        editable,
                        editable_iface,
                        has_selection = selected_text.is_some(),
                        "resolved AT-SPI2 focused element"
                    );
                    return Ok(FocusedNode {
                        conn,
                        bus_name: bus,
                        object_path: path,
                        context: FocusedAppContext {
                            app_id,
                            app_name,
                            window_title,
                            is_terminal: is_term,
                            editable,
                            selected_text,
                        },
                        editable_text_iface: editable_iface,
                        text_iface,
                    });
                }

                if depth < MAX_TREE_DEPTH
                    && let Ok(children) = proxy.get_children().await
                {
                    for child in children.into_iter().rev().take(32) {
                        if !child.is_null()
                            && let Some(cbus) = child.name_as_str()
                        {
                            stack.push((
                                cbus.to_owned(),
                                child.path_as_str().to_owned(),
                                depth + 1,
                            ));
                        }
                    }
                }
            }
        }
    }

    Err(HostError::Atspi(
        "no focused AT-SPI2 accessible node found".to_owned(),
    ))
}

async fn read_selection_from_node(
    conn: &AccessibilityConnection,
    bus: &str,
    path: &str,
) -> Option<String> {
    let proxy = TextProxy::builder(conn.connection())
        .destination(bus.to_owned())
        .ok()?
        .path(path.to_owned())
        .ok()?
        .build()
        .await
        .ok()?;
    let n_sel = proxy.get_n_selections().await.ok()?;
    if n_sel <= 0 {
        return None;
    }
    let (start, end) = proxy.get_selection(0).await.ok()?;
    if end <= start {
        return None;
    }
    let text = proxy.get_text(start, end).await.ok()?;
    if text.is_empty() { None } else { Some(text) }
}

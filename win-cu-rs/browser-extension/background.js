// win-cu-rs v1.8.0 MV3 Service Worker Browser Bridge
// Strict Fable 5.2 invariants:
// - Connects lazily to stateless win-cu-nm-shim.exe (no keep-alive timer hacks).
// - Recursive OOPIF auto-attach via Target.setAutoAttach({ flatten: true }).
// - Exposes 6+ high-level commands; Fetch.* is permanently rejected.
// - Reports chrome.debugger.onDetach & runtime_blocked_hosts immediately -> UnknownEffect / WGC fallback.

const HOST_NAME = "com.wincu.rs.bridge";
const CDP_VERSION = "1.3";

let nativePort = null;
const attachedTabs = new Map(); // tabId -> { sessions: Set<string>, domGen: number }
const inFlightByTab = new Map(); // tabId -> Set<number> (txn_id)

function ensurePort() {
  if (nativePort) return nativePort;
  nativePort = chrome.runtime.connectNative(HOST_NAME);
  nativePort.onMessage.addListener(handleHostRequest);
  nativePort.onDisconnect.addListener(() => {
    nativePort = null;
  });
  return nativePort;
}

function sendToHost(payload) {
  try {
    const port = ensurePort();
    port.postMessage(payload);
  } catch (err) {
    console.error("[win-cu-bridge] postMessage failed:", err);
  }
}

async function ensureAttached(tabId) {
  if (attachedTabs.has(tabId)) return attachedTabs.get(tabId);
  try {
    await chrome.debugger.attach({ tabId }, CDP_VERSION);
  } catch (err) {
    const msg = String(err?.message || err);
    if (msg.includes("blocked") || msg.includes("policy") || msg.includes("Cannot access")) {
      const e = new Error(msg);
      e.code = "ENTERPRISE_RUNTIME_BLOCKED_HOST";
      throw e;
    }
    throw err;
  }
  const state = { sessions: new Set(), domGen: 1 };
  attachedTabs.set(tabId, state);

  await cdpSend(tabId, null, "Page.enable", {});
  await cdpSend(tabId, null, "DOM.enable", {});
  await cdpSend(tabId, null, "Accessibility.enable", {});
  // P0-7: Recursively auto-attach cross-origin OOPIF payment iframes in flattened mode.
  await cdpSend(tabId, null, "Target.setAutoAttach", {
    autoAttach: true,
    waitForDebuggerOnStart: false,
    flatten: true,
  });
  return state;
}

function cdpSend(tabId, sessionId, method, params) {
  if (String(method).toLowerCase().startsWith("fetch.")) {
    return Promise.reject(new Error(`CDP_FETCH_DISABLED: ${method}`));
  }
  const target = sessionId ? { tabId, sessionId } : { tabId };
  return chrome.debugger.sendCommand(target, method, params || {});
}

chrome.debugger.onEvent.addListener((source, method, params) => {
  const st = attachedTabs.get(source.tabId);
  if (!st) return;
  if (method === "Target.attachedToTarget" && params?.sessionId) {
    st.sessions.add(params.sessionId);
    // Recursively enable DOM & Target.setAutoAttach inside each OOPIF target.
    cdpSend(source.tabId, params.sessionId, "DOM.enable", {}).catch(() => {});
    cdpSend(source.tabId, params.sessionId, "Target.setAutoAttach", {
      autoAttach: true,
      waitForDebuggerOnStart: false,
      flatten: true,
    }).catch(() => {});
  } else if (method === "Target.detachedFromTarget" && params?.sessionId) {
    st.sessions.delete(params.sessionId);
  } else if (method === "DOM.documentUpdated") {
    st.domGen += 1;
  }
});

// P0-5: Any debugger detach mid-command MUST notify host -> UnknownEffect (never Committed).
chrome.debugger.onDetach.addListener((source, reason) => {
  const tabId = source.tabId;
  attachedTabs.delete(tabId);
  const activeTxns = inFlightByTab.get(tabId);
  if (activeTxns && activeTxns.size > 0) {
    for (const txnId of activeTxns) {
      sendToHost({
        event: "detached",
        txn_id: txnId,
        reason: String(reason || "detached"),
      });
    }
    activeTxns.clear();
  }
});

async function collectPasswordBoxesInSession(tabId, sessionId, frameLabel, isOopif) {
  const boxes = [];
  const doc = await cdpSend(tabId, sessionId, "DOM.getDocument", { depth: -1, pierce: true });
  const rootId = doc?.root?.nodeId;
  if (!rootId) return boxes;
  const sel = 'input[type="password"], input[autocomplete*="cc-"], input[autocomplete="current-password"]';
  const found = await cdpSend(tabId, sessionId, "DOM.querySelectorAll", {
    nodeId: rootId,
    selector: sel,
  });
  for (const nodeId of found?.nodeIds || []) {
    try {
      const bm = await cdpSend(tabId, sessionId, "DOM.getBoxModel", { nodeId });
      const q = bm?.model?.border;
      if (q && q.length >= 8) {
        const xs = [q[0], q[2], q[4], q[6]];
        const ys = [q[1], q[3], q[5], q[7]];
        const minX = Math.min(...xs);
        const minY = Math.min(...ys);
        boxes.push({
          x: minX,
          y: minY,
          width: Math.max(...xs) - minX,
          height: Math.max(...ys) - minY,
          frame_id: frameLabel,
          is_oopif: isOopif,
        });
      }
    } catch (_) {
      // Node hidden/zero-size; skip safely.
    }
  }
  return boxes;
}

async function handleHostRequest(msg) {
  const txnId = msg?.txn_id ?? 0;
  const cmdObj = msg?.command;
  const tabId = cmdObj?.tab_id;
  if (!cmdObj || typeof tabId !== "number") {
    sendToHost({ event: "error", txn_id: txnId, code: "BAD_REQUEST", message: "missing command or tab_id" });
    return;
  }

  if (!inFlightByTab.has(tabId)) inFlightByTab.set(tabId, new Set());
  inFlightByTab.get(tabId).add(txnId);

  try {
    const st = await ensureAttached(tabId);
    let data = null;

    switch (cmdObj.cmd) {
      case "snapshot_ax_tree": {
        const ax = await cdpSend(tabId, null, "Accessibility.getFullAXTree", {
          max_depth: 12,
        });
        const maxNodes = Math.min(Number(cmdObj.max_nodes || 300), 1500);
        data = { trust: "UntrustedDom", nodes: (ax?.nodes || []).slice(0, maxNodes) };
        break;
      }
      case "query_elements": {
        const doc = await cdpSend(tabId, null, "DOM.getDocument", { depth: 2, pierce: true });
        const q = await cdpSend(tabId, null, "DOM.querySelectorAll", {
          nodeId: doc.root.nodeId,
          selector: String(cmdObj.selector || ""),
        });
        data = { trust: "UntrustedDom", node_ids: q?.nodeIds || [] };
        break;
      }
      case "get_box": {
        const bm = await cdpSend(tabId, null, "DOM.getBoxModel", {
          backendNodeId: cmdObj.node.backend_node_id,
        });
        const q = bm.model.border;
        data = {
          x: Math.min(q[0], q[2], q[4], q[6]),
          y: Math.min(q[1], q[3], q[5], q[7]),
          width: Math.max(q[0], q[2], q[4], q[6]) - Math.min(q[0], q[2], q[4], q[6]),
          height: Math.max(q[1], q[3], q[5], q[7]) - Math.min(q[1], q[3], q[5], q[7]),
          frame_id: cmdObj.node.frame_id,
          is_oopif: false,
        };
        break;
      }
      case "click_element": {
        const bm = await cdpSend(tabId, null, "DOM.getBoxModel", {
          backendNodeId: cmdObj.node.backend_node_id,
        });
        const q = bm.model.content;
        const cx = (q[0] + q[2] + q[4] + q[6]) / 4;
        const cy = (q[1] + q[3] + q[5] + q[7]) / 4;
        await cdpSend(tabId, null, "Input.dispatchMouseEvent", {
          type: "mousePressed",
          x: cx,
          y: cy,
          button: "left",
          clickCount: 1,
        });
        await cdpSend(tabId, null, "Input.dispatchMouseEvent", {
          type: "mouseReleased",
          x: cx,
          y: cy,
          button: "left",
          clickCount: 1,
        });
        data = { clicked: true, css_x: cx, css_y: cy };
        break;
      }
      case "type_into": {
        await cdpSend(tabId, null, "DOM.focus", {
          backendNodeId: cmdObj.node.backend_node_id,
        });
        await cdpSend(tabId, null, "Input.insertText", { text: String(cmdObj.text || "") });
        data = { typed_chars: String(cmdObj.text || "").length };
        break;
      }
      case "wait_ready": {
        const idleMs = Math.max(50, Number(cmdObj.idle_ms || 150));
        const maxMs = Math.min(10000, Math.max(idleMs, Number(cmdObj.max_ms || 2000)));
        const start = Date.now();
        let lastGen = st.domGen;
        let stableSince = Date.now();
        while (Date.now() - start < maxMs) {
          await new Promise((r) => setTimeout(r, 40));
          if (st.domGen !== lastGen) {
            lastGen = st.domGen;
            stableSince = Date.now();
          } else if (Date.now() - stableSince >= idleMs) {
            break;
          }
        }
        data = { ready: true, dom_gen: st.domGen, waited_ms: Date.now() - start };
        break;
      }
      case "get_password_boxes": {
        const allBoxes = [];
        allBoxes.push(...(await collectPasswordBoxesInSession(tabId, null, "main", false)));
        for (const sid of st.sessions) {
          try {
            allBoxes.push(...(await collectPasswordBoxesInSession(tabId, sid, sid, true)));
          } catch (_) {
            // Detached OOPIF session; ignore safely.
          }
        }
        data = { boxes: allBoxes };
        break;
      }
      default:
        throw new Error(`unsupported browser command: ${cmdObj.cmd}`);
    }

    sendToHost({ event: "ok", txn_id: txnId, dom_generation: st.domGen, data });
  } catch (err) {
    if (err?.code === "ENTERPRISE_RUNTIME_BLOCKED_HOST") {
      sendToHost({
        event: "enterprise_blocked",
        txn_id: txnId,
        host: String(tabId),
        detail: err.message,
      });
    } else {
      sendToHost({
        event: "error",
        txn_id: txnId,
        code: "CDP_COMMAND_FAILED",
        message: String(err?.message || err),
      });
    }
  } finally {
    inFlightByTab.get(tabId)?.delete(txnId);
  }
}

ensurePort();

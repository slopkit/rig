//! The session page's process script: streams logs over the WebSocket and filters
//! them by category.

pub(super) const PROCESS_SCRIPT: &str = r##"
    const processPane = document.getElementById("pane-process");
    const processToolbar = document.getElementById("process-toolbar");
    const CATEGORIES = __CATEGORIES__;
    const selectedCategories = new Set(CATEGORIES);
    function selectTab(tab) {
      document.querySelectorAll("[data-tab]").forEach((b) => {
        b.setAttribute("aria-selected", b.getAttribute("data-tab") === tab ? "true" : "false");
      });
      document.querySelectorAll(".log-pane").forEach((pane) => {
        pane.classList.toggle("active", pane.getAttribute("data-stream") === tab);
      });
      processToolbar?.classList.toggle("active", tab === "process");
    }
    function applyHashTab() {
      selectTab(location.hash === "#process" ? "process" : "session");
    }
    document.querySelectorAll("[data-tab]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const tab = btn.getAttribute("data-tab");
        selectTab(tab);
        history.replaceState(null, "", tab === "process" ? "#process" : location.pathname + location.search);
      });
    });
    applyHashTab();
    window.addEventListener("hashchange", applyHashTab);
    function frameTime(at) {
      const date = at ? new Date(at) : new Date();
      if (Number.isNaN(date.getTime())) return "--:--:--";
      const pad = (n) => String(n).padStart(2, "0");
      return pad(date.getHours()) + ":" + pad(date.getMinutes()) + ":" + pad(date.getSeconds());
    }
    function syncCategoryChips() {
      document.querySelectorAll("[data-category-chip]").forEach((chip) => {
        const on = selectedCategories.has(chip.getAttribute("data-category-chip"));
        chip.setAttribute("aria-pressed", on ? "true" : "false");
      });
      processPane?.classList.toggle("multi-category", selectedCategories.size > 1);
    }
    function applyCategoryFilter() {
      processPane?.querySelectorAll("[data-category]").forEach((frame) => {
        frame.style.display = selectedCategories.has(frame.getAttribute("data-category")) ? "" : "none";
      });
    }
    document.querySelectorAll("[data-category-chip]").forEach((chip) => {
      chip.addEventListener("click", () => {
        const category = chip.getAttribute("data-category-chip");
        if (selectedCategories.has(category)) selectedCategories.delete(category);
        else selectedCategories.add(category);
        syncCategoryChips();
        applyCategoryFilter();
      });
    });
    syncCategoryChips();
    const wsPath = __LOGS_WS__;
    function appendProcess(frame) {
      if (!processPane || frame.stream !== "process") return;
      const category = frame.category || "runtime";
      const line = document.createElement("span");
      line.className = "log-frame";
      line.setAttribute("data-category", category);
      if (frame.channel === "stderr") line.classList.add("log-line-err");
      const at = document.createElement("span");
      at.className = "log-frame-time";
      at.textContent = frameTime(frame.at) + " ";
      const label = document.createElement("span");
      label.className = "log-frame-cat";
      label.textContent = category + " ";
      const text = document.createElement("span");
      text.textContent = frame.text;
      line.append(at, label, text);
      if (!selectedCategories.has(category)) line.style.display = "none";
      // Only follow the tail when the reader is already at it. Yanking a
      // scrolled-up pane to the bottom makes older lines unreadable.
      const stick = processPane.scrollTop + processPane.clientHeight >= processPane.scrollHeight - 8;
      processPane.appendChild(line);
      if (stick) processPane.scrollTop = processPane.scrollHeight;
    }
    const HEARTBEAT_MS = __HB__;
    const STALE_MS = __STALE__;
    const RECONNECT_MS = __RECONNECT__;
    let stopped = false;
    let opened = false;
    let socket = null;
    let heartbeat;
    let stale;
    let reconnect;
    function clearTimers() {
      if (heartbeat !== undefined) clearInterval(heartbeat);
      if (stale !== undefined) clearTimeout(stale);
      if (reconnect !== undefined) clearTimeout(reconnect);
      heartbeat = stale = reconnect = undefined;
    }
    function detach() {
      if (!socket) return;
      socket.onopen = socket.onclose = socket.onerror = socket.onmessage = null;
      try { socket.close(); } catch {}
      socket = null;
    }
    function scheduleReconnect() {
      clearTimers();
      detach();
      if (stopped) return;
      reconnect = setTimeout(connect, RECONNECT_MS);
    }
    function armStale() {
      if (stale !== undefined) clearTimeout(stale);
      stale = setTimeout(scheduleReconnect, STALE_MS);
    }
    function connect() {
      clearTimers();
      detach();
      if (stopped) return;
      const proto = location.protocol === "https:" ? "wss:" : "ws:";
      opened = false;
      socket = new WebSocket(proto + "//" + location.host + wsPath);
      socket.onopen = () => {
        if (stopped) return;
        opened = true;
        heartbeat = setInterval(() => { try { socket.send(JSON.stringify({ type: "ping" })); } catch {} }, HEARTBEAT_MS);
        armStale();
      };
      socket.onclose = () => {
        if (stopped) return;
        if (!opened) return;
        scheduleReconnect();
      };
      socket.onmessage = (ev) => {
        armStale();
        let msg;
        try { msg = JSON.parse(ev.data); } catch { return; }
        if (msg.type === "ping") { try { socket.send(JSON.stringify({ type: "pong" })); } catch {} return; }
        if (msg.type === "pong") return;
        if (msg.type === "backlog" && Array.isArray(msg.frames)) {
          for (const frame of msg.frames) appendProcess(frame);
        } else if (msg.type === "frame") {
          appendProcess(msg);
        }
      };
    }
    const statusChip = document.getElementById("session-status-chip");
    const sessionId = __SESSION_ID__;
    const initialStatus = __STATUS__;
    let lastStatus = initialStatus;
    if (__VALID__ && statusChip && sessionId) {
      const paintStatus = (status) => {
        if (!status) return;
        statusChip.textContent = status;
        statusChip.className =
          "chip" +
          (status === "creating" ? " chip-creating" : "") +
          (status === "running" ? " chip-running" : "") +
          (status === "failed" ? " chip-failed" : "") +
          (status === "archived" || status === "stopped" || status === "recycled" ? " chip-muted" : "");
        // The chat derives "running" from its local turn. If the ACP prompt
        // response is lost, the idle session status is the only end-of-turn
        // signal, so end the running turn here too. `finishTurn` is a no-op when
        // the turn already finished.
        const chatEl = document.getElementById("pane-session");
        if (chatEl && status === "idle" && lastStatus === "running") {
          chatEl.finishTurn?.();
        }
        chatEl?.setSession?.({ status });
        // A terminal status changes the whole page: it adds an error line,
        // hides Stop, or makes the composer readonly. A reload is the simplest
        // way to get the server-rendered state.
        const terminal =
          status === "failed" ||
          status === "stopped" ||
          status === "archived" ||
          status === "recycled";
        if (status !== lastStatus && terminal) {
          location.reload();
          return;
        }
        lastStatus = status;
      };
      const pollStatus = async () => {
        try {
          const res = await fetch("/v1/sessions/" + encodeURIComponent(sessionId), { headers: { Accept: "application/json" } });
          if (!res.ok) return;
          const data = await res.json();
          paintStatus(data && data.status);
        } catch {}
      };
      pollStatus();
      setInterval(pollStatus, 5000);
    }
    if (__VALID__) connect();
"##;

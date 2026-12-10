//! The start form's script: paints the picked agent's face and keeps the typed
//! value.

pub(super) const START_AGENT_SCRIPT: &str = r##"
    const agentCombo = document.getElementById("start-agent-combo");
    const agentField = document.getElementById("start-agent");
    const agentFace = document.querySelector(".agent-picker-face");
    const agentAvatar = document.getElementById("start-agent-avatar");
    const agentName = document.getElementById("start-agent-name");
    const agentTag = document.getElementById("start-agent-tag");
    const agentOptions = JSON.parse(document.getElementById("start-agent-options")?.textContent || "[]");
    const agentNote = document.getElementById("start-agent-note");
    const agentError = document.getElementById("start-agent-error");
    const envField = document.getElementById("start-env");
    // The combobox resets its input when the list closes, so keep the last
    // typed value here. Otherwise clicking Start after a typed ref submits an
    // empty agent.
    let typedAgent = "";
    function showAgentError(message) {
      if (!agentError) return;
      agentError.textContent = message || "";
      agentError.hidden = !message;
    }
    // The agent's declared env, one KEY=value line per var. A non-secret default
    // is pre-filled so the human sees the value the layer expects; a secret (or a
    // var with no default) is listed by name with an empty value. Each var gets a
    // comment line naming it and its description, so the description can never be
    // read as the value.
    function envLines(agent) {
      const secrets = Array.isArray(agent?.secrets) ? agent.secrets : [];
      if (!secrets.length) return "";
      const lines = [];
      for (const s of secrets) {
        const parts = [s.name + ":"];
        if (s.description) parts.push(s.description);
        parts.push(s.required ? "(required)" : "(optional)");
        lines.push("# " + parts.join(" "));
        lines.push(s.secret || s.default == null ? s.name + "=" : s.name + "=" + s.default);
      }
      return lines.join("\n") + "\n";
    }
    function paintEnv(image) {
      if (!envField) return;
      const hit = agentOptions.find((a) => a.image === image);
      envField.value = hit ? envLines(hit) : "";
    }
    function parseAgentRef(image) {
      try {
        // Card URL: …/agents/<name>/tags/<tag> or …/agents/<name>.
        const parts = new URL(image).pathname.split("/").filter(Boolean);
        const t = parts.lastIndexOf("tags");
        if (t > 0 && t + 1 < parts.length) return { name: parts[t - 1], tag: parts[t + 1] };
        const leaf = parts.pop() || image;
        const c = leaf.lastIndexOf(":");
        if (c > 0) return { name: leaf.slice(0, c), tag: leaf.slice(c + 1) };
        return { name: leaf, tag: "" };
      } catch {
        const leaf = image.split("@")[0].split("#")[0].split("/").pop() || image;
        const c = leaf.lastIndexOf(":");
        if (c > 0) return { name: leaf.slice(0, c), tag: leaf.slice(c + 1) };
        return { name: leaf, tag: "" };
      }
    }
    // The command line under the form says what the same start looks like from
    // a terminal, so the page teaches the CLI it stands in for.
    const cmdAgent = document.getElementById("start-cmd-agent");
    const cmdPrompt = document.getElementById("start-cmd-prompt");
    const promptField = document.getElementById("start-prompt");
    const shellQuote = (value) => "'" + value.replace(/'/g, "'\\''") + "'";
    function paintCmd() {
      if (cmdAgent) {
        const image = agentField?.value || "";
        const hit = agentOptions.find((a) => a.image === image);
        const ref = hit ? (hit.tag ? hit.name + ":" + hit.tag : hit.name) : image;
        cmdAgent.textContent = ref ? shellQuote(ref).replace(/^'([\w.:\/@-]+)'$/, "$1") : "<agent>";
      }
      if (cmdPrompt) {
        const text = (promptField?.value || "").trim().replace(/\s+/g, " ");
        cmdPrompt.replaceChildren();
        if (text) {
          const flag = document.createElement("span");
          flag.className = "flag";
          flag.textContent = "--prompt";
          const str = document.createElement("span");
          str.className = "str";
          str.textContent = shellQuote(text.length > 140 ? text.slice(0, 140) + "…" : text);
          cmdPrompt.append(" ", flag, " ", str);
        }
      }
    }
    promptField?.addEventListener("input", paintCmd);
    function paintAgent(image) {
      if (!agentField) return;
      agentField.value = image || "";
      paintEnv(image);
      paintCmd();
      if (image) showAgentError("");
      if (!image) { agentFace?.classList.add("is-empty"); return; }
      const hit = agentOptions.find((a) => a.image === image);
      const parsed = parseAgentRef(image);
      const name = hit?.name || parsed.name;
      const tag = hit?.tag || parsed.tag;
      const avatar = hit?.avatarSrc || ("/avatars/" + encodeURIComponent(name) + ".svg");
      agentFace?.classList.remove("is-empty");
      if (agentAvatar) {
        agentAvatar.setAttribute("src", avatar);
        agentAvatar.setAttribute("initials", (name || "?").slice(0, 2).toUpperCase());
      }
      if (agentName) agentName.textContent = name;
      if (agentTag) { agentTag.textContent = tag ? ":" + tag : ""; agentTag.hidden = !tag; }
      if (agentNote) {
        const pending = hit?.pulled === false;
        agentNote.textContent = pending ? "pulls on first start" : "";
        agentNote.hidden = !pending;
      }
    }
    function commitTyped(raw) {
      const value = (raw || "").trim();
      if (!value) return false;
      const hit = agentOptions.find((a) => a.image === value || a.name === value || a.name + ":" + a.tag === value);
      // A bare filter (for example "agency") is not an image. Only accept a
      // known option, a name:tag, or something with a repo path.
      if (!hit && !value.includes("/") && !value.includes(":")) return false;
      paintAgent(hit ? hit.image : value);
      if (agentCombo && hit) agentCombo.setAttribute("value", hit.image);
      return true;
    }
    agentCombo?.addEventListener("input", () => {
      typedAgent = agentCombo?.shadowRoot?.querySelector("input")?.value?.trim() || "";
    });
    agentCombo?.addEventListener("vk-open", () => { typedAgent = ""; });
    agentCombo?.addEventListener("vk-change", (event) => {
      typedAgent = "";
      paintAgent(event.detail?.value || "");
    });
    const picker = document.querySelector(".agent-picker");
    picker?.addEventListener("paste", (event) => {
      const text = event.clipboardData?.getData("text")?.trim();
      if (!text) return;
      event.preventDefault();
      commitTyped(text);
      if (agentCombo) agentCombo.setAttribute("value", text);
    }, true);
    document.querySelector(".start-form")?.addEventListener("submit", (event) => {
      if (!agentField?.value) {
        const typed = agentCombo?.shadowRoot?.querySelector("input")?.value?.trim() || typedAgent;
        if (typed) commitTyped(typed);
      }
      if (!agentField?.value) {
        event.preventDefault();
        showAgentError("Pick an agent before starting.");
        agentCombo?.focus();
      }
    });
"##;

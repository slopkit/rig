//! The session page's chat script: mounts `<slopkit-chat>` over the ACP
//! transport.

pub(super) const CHAT_SCRIPT: &str = r##"<script type="module" id="chat-script">
  import "@slopkit/chat";
  import { acpChat } from "@slopkit/chat/transport";
  import { showSession } from "/assets/session-data.js";
  const chat = document.getElementById("pane-session");
  const sessionId = __SESSION_ID__;
  const agent = __AGENT__;
  const uptime = __UPTIME__;
  const image = __IMAGE__;
  const status = __STATUS__;
  const valid = __VALID__;
  // Follow the colour scheme as the page does, also when it changes.
  const scheme = matchMedia("(prefers-color-scheme: dark)");
  scheme.addEventListener("change", () => chat?.setAttribute("theme", scheme.matches ? "dark" : "light"));
  if (chat && !valid) chat.setAttribute("disabled", "");
  if (chat && valid) {
    // `baseUrl` is for @slopkit/chat 0.1, which reads the session itself. Drop
    // it once ui.slopkit.dev serves 0.2.
    chat.setSession({ baseUrl: location.origin, sessionId, agent, uptime, image, status });
    // Same-origin page: the session data routes authenticate by cookie.
    showSession(chat, { baseUrl: location.origin, sessionId });
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    const acp = acpChat({ url: proto + "//" + location.host + "/v1/acp", sessionId });
    // Pass the whole client, not just its source: the element then owns the
    // prompt round trip and can finish the turn when `session/prompt` resolves.
    chat.connect(acp);

    // The composer owns the attach-file button. Uploads land in
    // `$HOME/uploads/` (never the workdir); the element turns the returned path
    // into prompt text, so the agent reads the file without a `cd` or a paste.
    const fileInput = document.createElement("input");
    fileInput.type = "file";
    fileInput.multiple = true;
    fileInput.hidden = true;
    document.body.appendChild(fileInput);
    chat.addEventListener("file-request", () => fileInput.click());
    fileInput.addEventListener("change", async () => {
      const files = Array.from(fileInput.files || []);
      fileInput.value = "";
      for (const file of files) {
        const safe = file.name.replace(/[^A-Za-z0-9._-]+/g, "_");
        const relative = "attachments/" + Date.now() + "-" + safe;
        try {
          const response = await fetch(
            "/v1/sessions/" + encodeURIComponent(sessionId) + "/files?path=" + encodeURIComponent(relative),
            { method: "POST", credentials: "same-origin", body: file },
          );
          const body = await response.json().catch(() => ({}));
          if (!response.ok) throw new Error(body.error || response.status + " " + response.statusText);
          chat.addAttachment({
            id: crypto.randomUUID ? crypto.randomUUID() : String(Date.now()) + "-" + safe,
            kind: "file",
            name: file.name,
            path: body.path,
            size: file.size,
          });
        } catch (error) {
          console.error("upload failed", error);
        }
      }
    });
  }
</script>"##;

//! The session list's refresh script: repaints the list and the stats row.

/// Refresh only the parts of the sessions page that change. A full reload
/// would wipe the start form, the open Settings modal, and scroll position.
pub(super) const SUMMARY_REFRESH_SCRIPT: &str = r##"
    const REFRESH_MS = 5000;
    let refreshing = false;
    async function refreshSessions() {
      if (refreshing || document.hidden) return;
      // Do not replace rows under the keyboard focus. The uptime text changes
      // every minute, so an unconditional swap would drop focus for keyboard
      // users once a minute.
      const list = document.getElementById("session-list");
      if (list?.contains(document.activeElement)) return;
      refreshing = true;
      try {
        const res = await fetch(location.href, {
          headers: { Accept: "text/html" },
          cache: "no-store",
        });
        if (!res.ok) return;
        const next = new DOMParser().parseFromString(await res.text(), "text/html");
        for (const id of ["stats-row", "session-list"]) {
          const incoming = next.getElementById(id);
          const current = document.getElementById(id);
          if (incoming && current && incoming.innerHTML !== current.innerHTML) {
            current.innerHTML = incoming.innerHTML;
          }
        }
        // The server rendered the filter of the URL it was asked for; a click
        // during the fetch may have changed it since.
        if (typeof applySessionFilter === "function") applySessionFilter();
      } catch {} finally {
        refreshing = false;
      }
    }
    setInterval(refreshSessions, REFRESH_MS);
"##;

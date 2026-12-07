
  // Preserves the account sidebar's group open/closed state across Turbo Drive
  // navigations so the sidebar height stays stable and the scroll position
  // (restored by the `preserve-scroll` controller) is not clamped to the top.
  //
  // Each account group is a <details> whose open state is decided server-side:
  // a group is open when it holds the active account or is in the user's
  // "always expanded" preference. Navigating between accounts re-renders a
  // different set of open groups, which changes the sidebar's scrollHeight.
  // If the new sidebar is shorter than the saved offset, the browser clamps
  // the restored scrollTop to the new maximum and the user sees the sidebar
  // jump back up. This script records the open/closed state of every group
  // before the navigation and re-applies it after the render (so a group the
  // user collapsed stays collapsed, even one the server would re-open from the
  // "always expanded" preference), keeps the group holding the active account
  // open, forces a synchronous layout pass, and re-applies the saved scrollTop
  // so the offset is valid again.
  //
  // groupKeyOf() derives a tab-independent group key from either markup shape:
  //   (a) the NEW sidebar partial / balance sheet, which carry
  //       data-group-key on the <details> or its wrapper, or
  //   (b) the OLD sidebar partial, whose wrapper id is <tab>_<group>
  //       (all_/asset_/liability_, plus the mobile_ variant) with no
  //       data-group-key. A key is only accepted if it is a known account
  //       category, so unrelated <details> widgets are never treated as
  //       account groups. This makes the fix tolerant of a mixed deployment
  //       where the sidebar partial and the balance sheet differ.
  //
  // State lives on a window global so it survives Turbo Drive visits (the
  // window is not replaced, only the body). The listeners are bound once;
  // the trailing restore() also covers a full (non-Turbo) page load, where
  // the global is fresh and the call is a no-op.
  (function () {
    var state = window.__sidebarScrollPreserve ||
      (window.__sidebarScrollPreserve = { groupStates: null, scrollTop: null });

    var PREFIX_RE = /^(mobile_)?(all|asset|liability)_/;
    // Accepted group keys, derived from Accountable::TYPES at render time
    // so the set stays in sync with the source of truth: adding a new
    // accountable type cannot silently recreate the "open group not
    // re-opened after navigation" gap. `to_json` escapes <>& as unicode
    // (safe inside a <script> tag); `raw` keeps ERB from double-escaping.
    var GROUP_KEYS = new Set(__GROUP_KEYS__);

    function container() { return document.getElementById("sidebar-scroll"); }

    function validKey(value) {
      return value && GROUP_KEYS.has(value) ? value : null;
    }

    // Derive a tab-independent group key from a <details>, or null if it is
    // not an account group.
    function groupKeyOf(details) {
      var root = container();
      if (!root || !root.contains(details)) return null;
      // 1. data-group-key on the <details> or its nearest wrapper.
      for (var node = details; node && node !== root; node = node.parentElement) {
        if (node.hasAttribute("data-group-key")) {
          return validKey(node.getAttribute("data-group-key"));
        }
      }
      // 2. Wrapper id with the tab prefix stripped (old partial).
      for (var w = details.parentElement; w && w !== root; w = w.parentElement) {
        if (w.id && PREFIX_RE.test(w.id)) {
          return validKey(w.id.replace(PREFIX_RE, ""));
        }
      }
      return null;
    }

    function groupDetails() {
      var root = container();
      if (!root) return [];
      return Array.prototype.slice.call(root.querySelectorAll("details"));
    }

    // Prototype-free map of group key -> open/closed for every account group,
    // or null when there are no account groups at all. Storing the explicit
    // boolean (not just the open keys) lets restore() keep a group the user
    // collapsed closed, including groups the server re-opens from the
    // "always expanded" preference.
    function groupStates() {
      var states = null;
      groupDetails().forEach(function (d) {
        var k = groupKeyOf(d);
        if (k) {
          if (!states) states = Object.create(null);
          states[k] = d.open;
        }
      });
      return states;
    }

    // Key of the group holding the active account, or null. The active account
    // link is marked data-active-account in the sidebar partial; every copy of
    // the account (per tab panel, desktop + mobile) shares the same group key,
    // so the first match resolves to the right group.
    function activeGroupKey() {
      var root = container();
      if (!root) return null;
      var active = root.querySelector("[data-active-account]");
      if (!active) return null;
      var d = active.closest("details");
      return d ? groupKeyOf(d) : null;
    }

    function capture() {
      var el = container();
      if (!el) return;
      state.groupStates = groupStates();
      // Always save the scroll offset, even when every group is collapsed:
      // the sidebar can still be scrolled (headers, "New" buttons, the bottom
      // of a long list), so coupling the save to "any group open" would drop
      // the offset in that case.
      state.scrollTop = el.scrollTop;
    }

    function restore() {
      var el = container();
      if (!el || !state.groupStates) return;
      var activeKey = activeGroupKey();
      // Re-apply the user's pre-navigation open/closed state to every group we
      // captured. A group the user collapsed stays closed even if the server
      // re-opens it (active account or "always expanded" preference); the group
      // holding the active account is forced open so it is never hidden.
      // Groups not in state.groupStates (new since capture) are left as the
      // server rendered them.
      groupDetails().forEach(function (d) {
        var k = groupKeyOf(d);
        if (!k || !Object.prototype.hasOwnProperty.call(state.groupStates, k)) return;
        d.open = (k === activeKey) ? true : state.groupStates[k];
      });
      // Force a synchronous layout pass so scrollHeight reflects the re-opened
      // groups before we write scrollTop; otherwise the browser clamps the
      // restored offset to the (still-short) container.
      void el.offsetHeight;
      if (typeof state.scrollTop === "number") el.scrollTop = state.scrollTop;
    }

    if (!window.__sidebarScrollPreserveBound) {
      window.__sidebarScrollPreserveBound = true;
      window.addEventListener("turbo:before-cache", capture);
      window.addEventListener("turbo:render", restore);
    }
    restore();
  })();


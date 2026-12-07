
    (function () {
      var apply = function () {
        var open = { left: __LEFT_OPEN__, right: false };
        var defaults = { left: 320, right: 400 }, absMax = { left: 480, right: 560 };
        var room = window.innerWidth - 84 - 400;
        var requested = {};
        ["left", "right"].forEach(function (side) {
          var stored = NaN;
          try {
            stored = parseInt(localStorage.getItem("sure.sidebarWidth." + side), 10);
          } catch (e) {}
          requested[side] = isFinite(stored) ? stored : defaults[side];
        });
        var clamp = function (side, otherWidth) {
          var max = Math.max(240, Math.min(absMax[side], room - otherWidth));
          return Math.round(Math.min(Math.max(requested[side], 240), max));
        };
        var width = { left: clamp("left", 0), right: clamp("right", 0) };
        for (var i = 0; i < 3; i++) {
          width.left = clamp("left", open.right ? width.right : 0);
          width.right = clamp("right", open.left ? width.left : 0);
        }
        ["left", "right"].forEach(function (side) {
          document.documentElement.style.setProperty("--" + side + "-sidebar-width", width[side] + "px");
        });
      };
      apply();
      if (document.addEventListener) {
        document.removeEventListener("turbo:before-render", window.sureSidebarWidthsBeforeRender);
        window.sureSidebarWidthsBeforeRender = apply;
        document.addEventListener("turbo:before-render", apply);
      }
    })();
  
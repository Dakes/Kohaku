// Applies the visitor's stored appearance before the first paint (web-ui: Appearance).
// Loaded without defer on purpose; anything but "light" or "dark" means the system's.
"use strict";
try {
  const stored = localStorage.getItem("kohaku-appearance");
  if (stored === "light" || stored === "dark") {
    document.documentElement.dataset.appearance = stored;
  }
} catch {
  // Storage blocked: the page follows the system setting.
}

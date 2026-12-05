// Progressive enhancements for every page (web-ui): the appearance switch, closing menus
// on Escape or an outside click, and one submission per form press. Pages work without it.
"use strict";
(() => {
  const KEY = "kohaku-appearance";
  const root = document.documentElement;

  const stored = () => {
    try {
      const value = localStorage.getItem(KEY);
      return value === "light" || value === "dark" ? value : "system";
    } catch {
      return "system";
    }
  };

  const apply = (choice) => {
    try {
      if (choice === "system") localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, choice);
    } catch {
      // Storage blocked: the choice lasts for this page only.
    }
    if (choice === "system") delete root.dataset.appearance;
    else root.dataset.appearance = choice;
    for (const button of document.querySelectorAll(".appearance button")) {
      button.setAttribute("aria-pressed", String(button.dataset.choice === choice));
    }
  };

  for (const group of document.querySelectorAll(".appearance")) {
    group.hidden = false;
    group.addEventListener("click", (event) => {
      const button = event.target.closest("button[data-choice]");
      if (button) apply(button.dataset.choice);
    });
  }
  apply(stored());

  // Menus are <details>: one open at a time, closed by Escape or a click elsewhere.
  const menus = () => document.querySelectorAll("details.menu[open]");
  document.addEventListener("click", (event) => {
    for (const menu of menus()) {
      if (!menu.contains(event.target)) menu.open = false;
    }
  });
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    for (const menu of menus()) {
      menu.open = false;
      menu.querySelector("summary").focus();
    }
  });
  document.addEventListener(
    "toggle",
    (event) => {
      const opened = event.target;
      if (!opened.matches?.("details.menu") || !opened.open) return;
      for (const menu of menus()) {
        if (menu !== opened && !menu.contains(opened)) menu.open = false;
      }
    },
    true,
  );

  // A pressed button shows it is working, and a second press sends nothing. Captured on
  // the document so it runs before a form's own handlers.
  document.addEventListener(
    "submit",
    (event) => {
      const form = event.target;
      if (form.dataset.busy === "true") {
        event.preventDefault();
        event.stopImmediatePropagation();
        return;
      }
      if (form.method.toLowerCase() !== "post") return;
      form.dataset.busy = "true";
      const button = event.submitter;
      if (button) button.setAttribute("aria-busy", "true");
    },
    true,
  );
  // A page restored from the back-forward cache starts idle again.
  window.addEventListener("pageshow", (event) => {
    if (!event.persisted) return;
    for (const form of document.querySelectorAll("form[data-busy]")) delete form.dataset.busy;
    for (const button of document.querySelectorAll("[aria-busy]")) button.removeAttribute("aria-busy");
  });
})();

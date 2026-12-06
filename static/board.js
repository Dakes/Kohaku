// The maintainer board (report-board: Moves in place, Dragging cards): a card moves in
// place, by dragging it onto an allowed column or from its menu. Its form is posted with
// back=none and only 204 counts as done; anything else puts the card back. Without this
// script the menus post normally and the board reloads.
"use strict";
(() => {
  const board = document.querySelector(".board[data-board=admin]");
  if (!board) return;
  const refused = document.getElementById("board-refused");
  const dialog = document.getElementById("close-dialog");
  // web-ui: Motion: state changes animate within 200 ms, and not at all on request.
  const reduced = matchMedia("(prefers-reduced-motion: reduce)");
  const EASE = "cubic-bezier(0.2, 0.8, 0.2, 1)";

  const column = (status) => board.querySelector(`.column[data-status="${status}"]`);

  // Shows the moves a card's status allows; returns the columns it may be dropped on.
  const refresh = (ticket) => {
    const targets = [];
    for (const move of ticket.querySelectorAll("[data-from]")) {
      const allowed = move.dataset.from.split(" ").includes(ticket.dataset.status);
      move.hidden = !allowed;
      if (allowed && move.dataset.column) targets.push(move.dataset.column);
    }
    return targets;
  };

  const count = (status, delta) => {
    const badge = column(status)?.querySelector(".column-count");
    if (!badge) return;
    badge.textContent = String(Number(badge.textContent) + delta);
    if (!reduced.matches) {
      badge.animate([{ transform: "scale(1.3)" }, { transform: "none" }], {
        duration: 200,
        easing: EASE,
      });
    }
  };

  // Changes the board, then slides every card of `columns` that moved from where it was
  // to where it is now, so the eye can follow the change.
  const glide = (columns, change) => {
    const cards = columns.flatMap((col) => (col ? [...col.querySelectorAll(".ticket")] : []));
    const before = new Map(cards.map((card) => [card, card.getBoundingClientRect()]));
    change();
    if (reduced.matches) return;
    for (const [card, was] of before) {
      if (card.hidden) continue;
      const now = card.getBoundingClientRect();
      const dx = was.left - now.left;
      const dy = was.top - now.top;
      if (Math.abs(dx) < 1 && Math.abs(dy) < 1) continue;
      card.animate(
        [{ transform: `translate(${dx}px, ${dy}px)` }, { transform: "none" }],
        { duration: 200, easing: EASE },
      );
    }
  };

  const closeMenus = (ticket) => {
    for (const menu of ticket.querySelectorAll("details.menu[open]")) menu.open = false;
  };

  const refuse = () => {
    refused.hidden = false;
    refused.focus();
  };

  // Undoes ui.js's mark of a submitted form, which otherwise blocks it until a reload.
  const release = (form, button) => {
    delete form.dataset.busy;
    button?.removeAttribute("aria-busy");
  };

  // Posts a form as its button would; true only for 204. A redirect, such as an expired
  // session's, is refused like any other answer.
  const post = async (form, button) => {
    const body = new URLSearchParams(new FormData(form, button));
    body.set("back", "none");
    // The kind filter only shapes a redirect back to the board, which none has.
    body.delete("kind");
    try {
      // formAction falls back to the page's URL, not the form's action.
      const url = button?.hasAttribute("formaction") ? button.formAction : form.action;
      const response = await fetch(url, {
        method: "POST",
        body,
        redirect: "manual",
        credentials: "same-origin",
      });
      return response.status === 204;
    } catch {
      return false;
    } finally {
      release(form, button);
    }
  };

  // Moves the card first, so the board feels instant, and puts it back if refused. A card
  // takes no second change while one is on its way.
  const move = async (ticket, form, button) => {
    if (ticket.dataset.busy) return;
    ticket.dataset.busy = "true";
    refused.hidden = true;
    const from = ticket.dataset.status;
    const to = (button?.dataset.column ?? form.dataset.column) || "";
    const place = [ticket.parentElement, ticket.nextElementSibling];
    const home = ticket.closest(".column");
    const target = to ? column(to)?.querySelector(".tickets") : null;
    closeMenus(ticket);
    glide([home, column(to)], () => {
      if (target) {
        target.prepend(ticket);
        ticket.dataset.status = to;
      } else {
        ticket.hidden = true;
      }
    });
    if (target) count(to, 1);
    count(from, -1);
    refresh(ticket);
    const done = await post(form, button);
    delete ticket.dataset.busy;
    if (done) {
      if (!target) ticket.remove();
      return;
    }
    glide([home, column(to)], () => {
      // The old neighbour may have moved meanwhile.
      if (place[1]?.parentElement === place[0]) place[0].insertBefore(ticket, place[1]);
      else place[0].append(ticket);
      ticket.hidden = false;
      ticket.dataset.status = from;
    });
    if (target) count(to, -1);
    count(from, 1);
    refresh(ticket);
    refuse();
  };

  const setPriority = async (ticket, form, button) => {
    if (ticket.dataset.busy) return;
    ticket.dataset.busy = "true";
    refused.hidden = true;
    closeMenus(ticket);
    const done = await post(form, button);
    delete ticket.dataset.busy;
    if (!done) {
      refuse();
      return;
    }
    const select = form.elements.priority;
    const chip = ticket.querySelector(".priority");
    chip.className = `priority priority-${select.value}`;
    chip.textContent = select.selectedOptions[0].textContent;
    chip.hidden = select.value === "none";
  };

  board.addEventListener("submit", (event) => {
    const ticket = event.target.closest(".ticket");
    if (!ticket) return;
    event.preventDefault();
    const form = event.target;
    // A card takes one change at a time; this one is dropped, so its form must not stay busy.
    if (ticket.dataset.busy) {
      release(form, event.submitter);
      return;
    }
    if (form.matches(".ticket-priority")) setPriority(ticket, form, event.submitter);
    else move(ticket, form, form.matches(".ticket-moves") ? event.submitter : null);
  });

  // Drag and drop, for mouse users; the menus serve touch and keyboard.
  let dragged = null;
  const clearDrop = () => {
    board.classList.remove("dragging");
    for (const col of board.querySelectorAll(".column")) {
      col.classList.remove("drop-ok", "drop-over");
    }
  };
  board.addEventListener("dragstart", (event) => {
    dragged = event.target.closest?.(".ticket");
    if (!dragged || dragged.dataset.busy) {
      dragged = null;
      event.preventDefault();
      return;
    }
    event.dataTransfer.effectAllowed = "move";
    event.dataTransfer.setData("text/plain", dragged.id);
    const targets = refresh(dragged);
    for (const col of board.querySelectorAll(".column")) {
      col.classList.toggle("drop-ok", targets.includes(col.dataset.status));
    }
    board.classList.add("dragging");
    // After the browser took its picture of the card for the pointer, which stays solid.
    const card = dragged;
    requestAnimationFrame(() => {
      if (dragged === card) card.classList.add("lifted");
    });
  });
  board.addEventListener("dragend", () => {
    dragged?.classList.remove("lifted");
    dragged = null;
    clearDrop();
  });
  board.addEventListener("dragover", (event) => {
    const col = event.target.closest(".column.drop-ok");
    if (!col || !dragged) return;
    event.preventDefault();
    for (const other of board.querySelectorAll(".drop-over")) {
      if (other !== col) other.classList.remove("drop-over");
    }
    col.classList.add("drop-over");
  });
  board.addEventListener("drop", (event) => {
    const col = event.target.closest(".column.drop-ok");
    if (!col || !dragged) return;
    event.preventDefault();
    const ticket = dragged;
    const status = col.dataset.status;
    ticket.classList.remove("lifted");
    clearDrop();
    const close = ticket.querySelector("form.ticket-close:not([hidden])");
    if (close && close.dataset.column === status) {
      dialog.dataset.ticket = ticket.id;
      // Escape keeps the last value, which must not close this report.
      dialog.returnValue = "";
      dialog.querySelector("input[name=reason]").value = "";
      dialog.showModal();
      return;
    }
    const button = [...ticket.querySelectorAll(".ticket-moves button:not([hidden])")].find(
      (b) => b.dataset.column === status,
    );
    if (button) move(ticket, button.form, button);
  });

  // The dialog asks for the public reason a move to Closed needs.
  dialog?.addEventListener("close", () => {
    if (dialog.returnValue !== "close") return;
    const ticket = document.getElementById(dialog.dataset.ticket);
    const form = ticket?.querySelector("form.ticket-close");
    if (!form) return;
    form.elements.reason.value = dialog.querySelector("input[name=reason]").value;
    move(ticket, form, form.querySelector("button"));
  });

  for (const ticket of board.querySelectorAll(".ticket")) refresh(ticket);
})();

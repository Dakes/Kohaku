// Solves the form's proof-of-work challenge in a web worker while the reporter types,
// then fills the hidden `pow` field and enables the submit button.
"use strict";
(() => {
  const form = document.querySelector("form[data-challenge]");
  if (!form) return;
  const button = form.querySelector("button[type=submit]");
  const status = form.querySelector(".pow-status");
  const worker = new Worker(form.dataset.worker);
  worker.onmessage = (event) => {
    form.elements.pow.value = event.data.challenge + "." + event.data.counter;
    button.disabled = false;
    status.textContent = "Ready to send.";
  };
  worker.onerror = () => {
    status.textContent = "This browser could not prepare the form. Reload the page to try again.";
  };
  status.textContent = "Preparing the form. This takes a few seconds…";
  worker.postMessage({
    challenge: form.dataset.challenge,
    difficulty: Number(form.dataset.difficulty),
  });
})();

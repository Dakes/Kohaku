// Solves a form's proof-of-work challenge in a web worker, then fills the hidden `pow`
// field: while the reporter types, or (data-solve="submit") only once the form is sent.
"use strict";
(() => {
  const form = document.querySelector("form[data-challenge]");
  if (!form) return;
  const button = form.querySelector("button[type=submit]");
  const status = form.querySelector(".pow-status");
  const onSubmit = form.dataset.solve === "submit";
  const solve = (done) => {
    const worker = new Worker(form.dataset.worker);
    worker.onmessage = (event) => {
      form.elements.pow.value = event.data.challenge + "." + event.data.counter;
      done();
    };
    worker.onerror = () => {
      status.textContent = "This browser could not prepare the form. Reload the page to try again.";
    };
    worker.postMessage({
      challenge: form.dataset.challenge,
      difficulty: Number(form.dataset.difficulty),
    });
  };
  if (onSubmit) {
    form.addEventListener("submit", (event) => {
      if (form.elements.pow.value) return;
      event.preventDefault();
      button.disabled = true;
      status.textContent = "Counting…";
      solve(() => form.submit());
    });
    button.disabled = false;
    return;
  }
  solve(() => {
    button.disabled = false;
    status.textContent = "Ready to send.";
  });
  status.textContent = "Preparing the form. This takes a few seconds…";
})();

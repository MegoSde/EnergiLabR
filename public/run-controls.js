(() => {
  const createForm = document.querySelector(".create-run-form");
  const nameInput = createForm.elements.namedItem("name");
  const createButton = createForm.querySelector('button[type="submit"]');
  function updateCreateButton() {
    createButton.disabled = nameInput.value.trim().length === 0;
  }
  nameInput.addEventListener("input", updateCreateButton);
  window.addEventListener("pageshow", updateCreateButton);
  updateCreateButton();

  const modal = document.getElementById("model");
  const server = document.getElementById("server-select");
  const start = document.getElementById("start-run");
  const status = document.getElementById("run-status");
  const buttons = document.querySelectorAll("[data-run-url]");
  let runUrl;
  let starting = false;

  function setStatus(message = "", blocked = false) {
    status.textContent = message;
    status.hidden = !message;
    for (const button of buttons) button.disabled = blocked;
    start.disabled = blocked || !server.value;
  }

  async function refreshStatus() {
    try {
      const response = await fetch("/runs/status", { cache: "no-store" });
      if (!response.ok) throw new Error();
      const { busy } = await response.json();
      if (!starting) setStatus(busy ? "Der er allerede en test eller plan i gang." : "", busy);
    } catch {
      if (!starting) setStatus("Kunne ikke hente status for kørsler.", true);
    }
  }

  for (const button of buttons) {
    button.addEventListener("click", () => {
      runUrl = button.dataset.runUrl;
      modal.style.display = "flex";
    });
  }

  modal.addEventListener("click", (event) => {
    if (event.target === modal) modal.style.display = "none";
  });

  start.addEventListener("click", async () => {
    if (!runUrl || !server.value || starting) return;
    starting = true;
    setStatus("Starter kørsel…", true);
    modal.style.display = "none";
    try {
      const response = await fetch(runUrl, { method: "POST", body: server.value });
      const message = await response.text();
      window.alert(message);
    } catch {
      window.alert("Kunne ikke starte kørslen.");
    } finally {
      starting = false;
      await refreshStatus();
    }
  });

  refreshStatus();
  window.setInterval(refreshStatus, 2000);
})();

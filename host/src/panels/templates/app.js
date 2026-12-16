const status = document.getElementById("status");
const count = document.getElementById("count");
const button = document.getElementById("increment");

async function read() {
  const response = await fetch("./api/state");
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  const value = await response.json();
  count.textContent = String(value.count);
  status.textContent = "已连接";
  status.classList.add("ok");
}

button.addEventListener("click", async () => {
  const response = await fetch("./api/increment", { method: "POST" });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  const value = await response.json();
  count.textContent = String(value.count);
});

read().catch(error => {
  status.textContent = "后端不可用";
  status.classList.add("bad");
  count.textContent = error.message;
});

// Opened panels stay mounted when another page is on screen. Stop timers,
// animation loops and audio while the panel is hidden, and refresh once when
// it comes back.
window.addEventListener("futurepanel:visibilitychange", (event) => {
  if (event.detail?.active) read().catch(() => {});
});

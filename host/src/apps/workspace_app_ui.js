// Small, dependency-free UI helpers for FutureOS apps.
// Provides accessible native controls styled with the shared app theme tokens.

export function el(tag, props = {}, children = []) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (key === "className") node.className = value;
    else if (key === "text") node.textContent = value;
    else if (key === "dataset") Object.assign(node.dataset, value);
    else if (key.startsWith("on") && typeof value === "function") node.addEventListener(key.slice(2).toLowerCase(), value);
    else if (value !== undefined && value !== null && value !== false) node.setAttribute(key, value === true ? "" : String(value));
  }
  for (const child of Array.isArray(children) ? children : [children]) {
    if (child === null || child === undefined) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
}

export function button(label, onClick, options = {}) {
  return el("button", { type: "button", className: `app-button ${options.variant ?? "secondary"}`, ...options, onClick }, label);
}

export function field(label, input) {
  const id = input.id || `field-${Math.random().toString(36).slice(2)}`;
  input.id = id;
  return el("label", { className: "app-field", for: id }, [
    el("span", { className: "app-field-label", text: label }),
    input,
  ]);
}

export function toast(message, { durationMs = 3000 } = {}) {
  const node = el("div", { className: "app-toast", role: "status", "aria-live": "polite", text: message });
  document.body.append(node);
  const remove = () => node.remove();
  const timer = setTimeout(remove, durationMs);
  return { element: node, close() { clearTimeout(timer); remove(); } };
}

export function mount(root, node) {
  if (typeof root === "string") root = document.querySelector(root);
  if (!root) throw new Error("mount root not found");
  root.replaceChildren(node);
  return root;
}

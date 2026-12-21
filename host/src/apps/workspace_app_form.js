// Small form helpers: read typed values and validate without a framework.

export function readForm(form, schema = {}) {
  const data = {};
  for (const element of Array.from(form.elements)) {
    if (!element.name || element.disabled) continue;
    const type = schema[element.name]?.type;
    if (element.type === "checkbox") data[element.name] = element.checked;
    else if (type === "number" || element.type === "number") {
      data[element.name] = element.value === "" ? null : Number(element.value);
    } else if (element.type === "number") data[element.name] = Number(element.value);
    else data[element.name] = element.value;
  }
  return data;
}

/** Validate required / number / min / max / pattern fields. Returns `{ ok, errors }`. */
export function validateForm(values, schema) {
  const errors = {};
  for (const [name, rule] of Object.entries(schema)) {
    const value = values[name];
    const empty = value === undefined || value === null || value === "";
    if (rule.required && empty) { errors[name] = rule.message || "Required"; continue; }
    if (empty) continue;
    if (rule.type === "number") {
      if (typeof value !== "number" || !Number.isFinite(value)) { errors[name] = rule.message || "Enter a number"; continue; }
      if (rule.min !== undefined && value < rule.min) { errors[name] = rule.message || `Must be at least ${rule.min}`; continue; }
      if (rule.max !== undefined && value > rule.max) { errors[name] = rule.message || `Must be at most ${rule.max}`; continue; }
    }
    if (rule.pattern && !new RegExp(rule.pattern).test(String(value))) {
      errors[name] = rule.message || "Invalid format";
    }
  }
  return { ok: Object.keys(errors).length === 0, errors };
}

/** Show validation errors next to inputs identified by `[data-field-error="<name>"]`. */
export function showFormErrors(form, errors) {
  for (const node of Array.from(form.querySelectorAll("[data-field-error]"))) {
    const name = node.getAttribute("data-field-error");
    node.textContent = errors[name] || "";
  }
  const first = Object.keys(errors)[0];
  if (first) form.querySelector(`[name="${first}"]`)?.focus?.();
}

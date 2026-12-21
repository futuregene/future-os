// Namespaced, size-bounded JSON persistence for app state.
// Storage failures (quota, disabled storage, corrupt JSON) are swallowed.

export function createStorage({ appId, prefix = "futureapp:store", storage, maxBytes = 256 * 1024 } = {}) {
  const backend = storage ?? (typeof localStorage !== "undefined" ? localStorage : null);
  const scope = `${prefix}:${appId || (typeof window !== "undefined" ? window.futureApp?.id : "") || "app"}`;
  const keyOf = key => `${scope}:${key}`;
  return {
    get(key, fallback = null) {
      try {
        const raw = backend?.getItem(keyOf(key));
        if (raw === null || raw === undefined) return fallback;
        return JSON.parse(raw);
      } catch { return fallback; }
    },
    set(key, value) {
      try {
        const raw = JSON.stringify(value);
        if (new TextEncoder().encode(raw).length > maxBytes) return false;
        backend?.setItem(keyOf(key), raw);
        return true;
      } catch { return false; }
    },
    remove(key) { try { backend?.removeItem(keyOf(key)); } catch {} },
    keys() {
      try {
        const keys = [];
        for (let index = 0; index < (backend?.length ?? 0); index += 1) {
          const name = backend.key(index);
          if (name?.startsWith(`${scope}:`)) keys.push(name.slice(scope.length + 1));
        }
        return keys;
      } catch { return []; }
    },
  };
}

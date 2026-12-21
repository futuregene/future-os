// Windowed table helpers: render only the visible slice of large datasets.

/** Slice rows for a zero-based window. */
export function windowRows(rows, { offset = 0, limit = 50 } = {}) {
  const start = Math.max(0, Math.min(rows.length, Math.floor(offset)));
  return rows.slice(start, start + Math.max(0, Math.floor(limit)));
}

/** Page metadata for a table footer. */
export function pageInfo(total, offset, limit) {
  if (total <= 0) return { page: 1, pages: 1, from: 0, to: 0, total: 0 };
  const pageSize = Math.max(1, Math.floor(limit));
  const pages = Math.max(1, Math.ceil(total / pageSize));
  const page = Math.min(pages, Math.floor(Math.max(0, offset) / pageSize) + 1);
  const from = (page - 1) * pageSize;
  return { page, pages, from: from + 1, to: Math.min(total, from + pageSize), total };
}

/** Sort non-mutatingly by a column value with optional direction. */
export function sortRows(rows, valueOf, direction = "asc") {
  const sign = direction === "desc" ? -1 : 1;
  return rows.slice().sort((left, right) => {
    const a = valueOf(left);
    const b = valueOf(right);
    if (a === b) return 0;
    if (a === null || a === undefined) return 1;
    if (b === null || b === undefined) return -1;
    return (a < b ? -1 : 1) * sign;
  });
}

/** Create a simple accessible table body updater for windowed rendering. */
export function createTable({ mount, columns, rows = [], pageSize = 50, onRowClick }) {
  const state = { rows: rows.slice(), offset: 0, pageSize };
  const table = document.createElement("table");
  table.className = "app-table";
  const thead = document.createElement("thead");
  const headRow = document.createElement("tr");
  for (const column of columns) {
    const th = document.createElement("th");
    th.textContent = typeof column === "string" ? column : column.label;
    headRow.append(th);
  }
  thead.append(headRow);
  const tbody = document.createElement("tbody");
  const footer = document.createElement("div");
  footer.className = "app-table-footer";
  table.append(thead, tbody);
  const target = typeof mount === "string" ? document.querySelector(mount) : mount;
  target.replaceChildren(table, footer);
  const render = () => {
    const info = pageInfo(state.rows.length, state.offset, state.pageSize);
    tbody.replaceChildren();
    for (const row of windowRows(state.rows, { offset: state.offset, limit: state.pageSize })) {
      const tr = document.createElement("tr");
      for (const column of columns) {
        const td = document.createElement("td");
        const text = typeof column === "string" ? row[column] : row[column.key];
        td.textContent = text === null || text === undefined ? "" : String(text);
        tr.append(td);
      }
      if (onRowClick) tr.addEventListener("click", () => onRowClick(row));
      tbody.append(tr);
    }
    footer.textContent = `${info.from}–${info.to} / ${info.total}`;
  };
  return {
    element: table,
    setRows(next) { state.rows = next.slice(); state.offset = 0; render(); },
    setOffset(next) { state.offset = Math.max(0, Math.min(next, Math.max(0, state.rows.length - 1))); render(); },
    state,
    render,
  };
}

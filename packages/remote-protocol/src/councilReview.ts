import type { CouncilAnchor, CouncilDocument, CouncilEntry, CouncilNote, CouncilSnapshot, CouncilVersion } from './council';

const hash = /^[a-f0-9]{64}$/;

// A page is a static JPEG, never an address, a PDF script or an Office file.
function pageImage(s: unknown) {
  if (typeof s !== 'string' || s.length > 1398104 || s.length % 4 || !/^[A-Za-z0-9+/]+={0,2}$/.test(s)) return false;
  const bytes = globalThis.atob(s);
  if (bytes.length > 1048576 || globalThis.btoa(bytes) !== s || !bytes.startsWith('\xff\xd8') || !bytes.endsWith('\xff\xd9')) return false;
  const word = (i: number) => (bytes.charCodeAt(i) << 8) + bytes.charCodeAt(i + 1);
  for (let i = 2; i + 9 < bytes.length;) {
    if (bytes.charCodeAt(i++) !== 255) return false;
    while (bytes.charCodeAt(i) === 255) i++;
    const tag = bytes.charCodeAt(i++);
    const size = word(i);
    if (size < 2 || i + size > bytes.length) return false;
    if (tag === 192 || tag === 194) {
      const w = word(i + 5), h = word(i + 3);
      return size >= 8 && w > 0 && h > 0 && w <= 4096 && h <= 4096 && w * h <= 4194304;
    }
    if (tag === 218 || tag === 217) return false;
    i += size;
  }
  return false;
}

export function councilDocument(content: string): CouncilDocument | undefined {
  try {
    if (!content || content.length > 8388608 || new TextEncoder().encode(content).length > 8388608) return;
    const doc: CouncilDocument = JSON.parse(content);
    if (!['pdf', 'ppt', 'pptx'].includes(doc.format) || typeof doc.name !== 'string' || !doc.name.trim()
      || /[\\/\u0000-\u001f]/.test(doc.name) || typeof doc.sourceDigest !== 'string' || !hash.test(doc.sourceDigest)
      || !Array.isArray(doc.pages) || !doc.pages.length || doc.pages.length > 100) return;
    if (doc.pages.every(p => typeof p.text === 'string' && new TextEncoder().encode(p.text).length <= 4000 && pageImage(p.image))) return doc;
  } catch { return; }
}

/** Do not substitute an updated record for the version the reader picked. */
export function councilVersionEntry(entry: CouncilEntry, version: CouncilVersion, reply: CouncilSnapshot): CouncilEntry | undefined {
  const s = entry.series;
  if (!s?.id || !reply?.signedIn || !reply.enabled || !entry.sessionId || !hash.test(version.artifactId) || !hash.test(version.digest)) return;
  const matches = (v: CouncilVersion) => v.number === version.number && v.workId === version.workId && v.revision === version.revision
    && v.runId === version.runId && v.artifactId === version.artifactId && v.digest === version.digest && v.title === version.title;
  if (s.versions.filter(matches).length !== 1) return;
  const rows = reply.entries.filter(x => x.id === version.workId);
  const row = rows[0];
  if (rows.length !== 1 || !row || row.kind !== 'work' || row.folded || row.sessionId !== entry.sessionId || row.projectId !== entry.projectId
    || row.runId !== version.runId || row.revision !== version.revision || row.series?.id !== s.id || row.series.number !== version.number
    || row.series.latest !== s.latest || !row.series.versions.some(matches) || reply.preview?.digest !== version.digest
    || reply.preview.id !== version.artifactId || reply.preview.title !== version.title) return;
  return row;
}

export function councilAnchor(data: unknown): CouncilAnchor | undefined {
  const m = data as { type?: string; anchor?: CouncilAnchor } | null;
  const a = m?.anchor;
  if (m?.type !== 'council-pick' || !a || a.page !== 1 || typeof a.quote !== 'string' || [...a.quote].length > 300
    || typeof a.selector !== 'string' || a.selector.length > 512 || !/^[a-z][a-z0-9\-:()> ]*$/i.test(a.selector)
    || ![a.x, a.y, a.width, a.height].every(n => Number.isFinite(n) && n >= 0 && n <= 1)
    || a.x + a.width > 1.000001 || a.y + a.height > 1.000001) return;
  return { page: 1, quote: a.quote, selector: a.selector, x: a.x, y: a.y, width: a.width, height: a.height };
}

// Overall feedback uses the same whole-page rectangle as the phone reader.
// Never invent an element or a point in the middle of the document for it.
export function councilGeneralNote(page: number, comment: string): CouncilNote {
  return { page, x: 0, y: 0, width: 1, height: 1, quote: '', comment: comment.trim() };
}

export function councilEntirePage(n: CouncilAnchor) {
  return !n.selector && !n.quote && n.x === 0 && n.y === 0 && n.width === 1 && n.height === 1;
}

// With anchored notes, the composer is a batch instruction, not another
// point on whichever page happens to be open when Send is pressed.
export function councilReviewBatch(notes: CouncilNote[], general: string, page: number, mode: 'ask' | 'revise', zh: boolean, title: string, version: number) {
  const extra = general.trim();
  const batch = !notes.length && extra ? [councilGeneralNote(page, extra)] : notes;
  const instruction = notes.length && extra ? `\n\n${zh ? '整体要求：' : 'Overall: '}${extra}` : '';
  return { notes: batch, text: councilReviewText(batch, mode, zh, title, version) + instruction };
}

export function councilReviewText(notes: CouncilNote[], mode: 'ask' | 'revise', zh: boolean, title: string, version: number) {
  const source = `${zh ? '成果：' : 'Result: '}${title.replace(/\s+/g, ' ').trim()} · V${version}`;
  const lead = mode === 'ask'
    ? (zh ? '请回答这些批注中的问题，不要修改成果。' : 'Please answer these notes without changing the result.')
    : (zh ? '请按批注生成完整新版，保留原版，并通过成果卡片交付新版。' : 'Create a complete new version from these notes. Keep the original and deliver the update as a result card.');
  const point = (x: number, y: number) => `${Math.round(100 * x)}%, ${Math.round(100 * y)}%`;
  return [source, lead, ...notes.map((n, i) => {
    const page = zh ? `第 ${n.page} 页` : `Page ${n.page}`;
    const quote = Array.from(n.quote.trim().replace(/\s+/g, ' '));
    const excerpt = quote.slice(0, 80).join('') + (quote.length > 80 ? '…' : '');
    const end = !excerpt && (n.width || n.height) ? ` → ${point(n.x + n.width, n.y + n.height)}` : '';
    const location = councilEntirePage(n) ? (zh ? '整页' : 'whole page') : point(n.x, n.y) + end;
    const citation = excerpt ? (zh ? `「${excerpt}」` : ` “${excerpt}”`) : '';
    return `${i + 1}. ${page}${citation} (${location}) · ${n.comment}`;
  })].join('\n');
}

// The report is parsed as inert data. Only this fixed bridge may run in the
// isolated reader. It reports a selection, never an action or a destination.
export function councilReviewHtml(html: string, notes: CouncilAnchor[] = []) {
  const data = JSON.stringify({ html, notes: notes.map(n => councilEntirePage(n) ? null : [n.x, n.y]) }).replace(/</g, '\\u003c');
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; font-src data:; style-src 'unsafe-inline'; script-src 'sha256-R8PLpNAhpAVlnB6/n8mJYVh/C22aMcFgnYyEJY3cUes='; base-uri 'none'; form-action 'none'"><meta name="viewport" content="width=device-width, initial-scale=1"></head><body><script type="application/json" id="review-data">${data}</script><script>${bridge}</script></body></html>`;
}

const bridge = String.raw`(()=>{
const {html,notes}=JSON.parse(document.getElementById('review-data').textContent);
const doc=new DOMParser().parseFromString(html,'text/html');
const send=data=>{if(window.ReactNativeWebView)window.ReactNativeWebView.postMessage(JSON.stringify(data));else parent.postMessage(data,'*')};
for(const el of doc.querySelectorAll('script,base,meta,link,iframe,frame,embed,object,video,audio,source,template,animate,set,foreignObject'))el.remove();
for(const el of doc.querySelectorAll('*'))for(const attr of Array.from(el.attributes)){
 const k=attr.name.toLowerCase();if(k.startsWith('on')||['action','formaction','href','xlink:href','ping','srcdoc','autofocus','target','contenteditable','srcset'].includes(k)||(k==='src'&&!/^data:image\/(png|jpeg|webp|gif);base64,/i.test(attr.value)))el.removeAttribute(attr.name);
}
for(const style of doc.head.querySelectorAll('style'))document.head.append(style);
document.body.replaceWith(doc.body);const body=document.body;
const style=document.createElement('style');style.textContent='html{cursor:crosshair}body *{cursor:crosshair!important}body:not([data-picking]) *:hover:not(:has(*:hover)){outline:2px dashed #077d75!important;outline-offset:2px}';document.head.append(style);
const size=()=>[Math.max(1,document.documentElement.scrollWidth,body.scrollWidth),Math.max(1,document.documentElement.scrollHeight,body.scrollHeight)];
const pins=notes.map((point,i)=>{if(!point)return null;const pin=document.createElement('span');pin.textContent=String(i+1);pin.style.cssText='position:absolute;z-index:2147483646;pointer-events:none;background:#04665e;color:white;border:2px solid white;border-radius:100%;font:600 12px/20px system-ui;width:20px;text-align:center;box-shadow:0 2px 6px #0004';document.documentElement.append(pin);return pin});
const fit=()=>{const [w,h]=size();pins.forEach((p,i)=>{if(!p)return;p.style.left=Math.max(1,Math.min(w-25,notes[i][0]*w-24))+'px';p.style.top=Math.max(1,Math.min(h-25,notes[i][1]*h-9))+'px'});send({type:'futureos-report-height',height:h})};
addEventListener('load',fit);addEventListener('resize',fit);if(window.ResizeObserver)new ResizeObserver(fit).observe(body);fit();
addEventListener('submit',e=>e.preventDefault(),true);
addEventListener('pointermove',()=>body.removeAttribute('data-picking'),true);
addEventListener('click',e=>{e.preventDefault();e.stopPropagation();const el=e.target;if(!(el instanceof Element)||!body.contains(el))return;
 const path=[];for(let t=el;t&&t!==body;t=t.parentElement){let i=1;for(let s=t.previousElementSibling;s;s=s.previousElementSibling)i++;path.unshift(t.localName+':nth-child('+i+')')}
 const selector=['body',...path].join('>');if(selector.length>512)return;
 const rect=el.getBoundingClientRect(),[w,h]=size(),clamp=n=>Math.max(0,Math.min(1,n)),x=clamp((rect.left+scrollX)/w),y=clamp((rect.top+scrollY)/h);
 const quote=Array.from((el.innerText||el.textContent||el.getAttribute('alt')||'').trim().replace(/\s+/g,' ')).slice(0,300).join('');
 body.setAttribute('data-picking','');
 send({type:'council-pick',anchor:{page:1,selector,quote,x,y,width:Math.min(1-x,clamp(rect.width/w)),height:Math.min(1-y,clamp(rect.height/h))}})
},true);
})()`;

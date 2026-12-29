import { createHash } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import type { CouncilEntry, CouncilSnapshot, CouncilVersion } from '../src/council';
import { councilOutcomes } from '../src/councilBrief';
import { councilAnchor, councilDocument, councilEntirePage, councilGeneralNote, councilReviewBatch, councilReviewHtml, councilReviewText, councilVersionEntry } from '../src/councilReview';

const first: CouncilVersion = { number: 1, workId: 'a', revision: 3, runId: 'run-a', artifactId: 'a'.repeat(64), title: 'First', digest: 'b'.repeat(64), atMs: 1 };
const next = { ...first, number: 2, workId: 'b', runId: 'run-b', artifactId: 'c'.repeat(64), digest: 'd'.repeat(64), atMs: 2 };
function work(v: CouncilVersion): CouncilEntry {
  return { kind: 'work', id: v.workId, sessionId: 's', projectId: 'p', runId: v.runId, revision: v.revision, title: 'Cover', text: 'Cover', updatedAtMs: v.atMs, status: 'accepted',
    series: { id: 'cover', number: v.number, latest: 2, versions: [next, first] }, artifacts: [{ id: v.artifactId, title: v.title, mime: 'text/html' }] };
}

describe('Council review', () => {
  it('shows one result across releases and their excerpts without hiding unrelated work or the only loaded version', () => {
    const a: CouncilEntry = { ...work(first), status: 'verified', buildId: 'old', evidence: 'old proof' };
    const b = work(next);
    const excerpt: CouncilEntry = { ...b, id: 'excerpt', series: undefined, kind: 'result', sourceId: b.id, status: 'saved' };
    const separate = { ...a, id: 'c', series: undefined };
    expect(councilOutcomes([a, b, excerpt, separate])).toEqual({ deliveries: [separate], previews: [b], excerpts: [] });
    expect(councilOutcomes([a]).deliveries).toEqual([a]);
    const identical = { ...b, series: undefined, unchangedFrom: a.id };
    expect(councilOutcomes([a, identical, excerpt])).toEqual({ deliveries: [a], previews: [], excerpts: [] });
    expect(councilOutcomes([identical, excerpt]).excerpts).toEqual([excerpt]);
    expect(councilOutcomes([a, { ...b, status: 'failed' }]).deliveries).toEqual([a]);
    expect(councilOutcomes([a, { ...b, projectId: 'other' }]).deliveries).toEqual([a]);
  });
  it('rejects stale, ambiguous and unrelated historical versions', () => {
    const a = work(first), b = work(next);
    const response = { enabled: true, signedIn: true, entries: [a], preview: { id: first.artifactId, title: first.title, digest: first.digest } } as CouncilSnapshot;
    expect(councilVersionEntry(b, first, response)).toBe(a);
    for (const delta of [{ sessionId: 's2' }, { projectId: undefined }, { revision: 7 }, { series: undefined }, { folded: true }, { runId: 'run-b' }]) {
      expect(councilVersionEntry(b, first, { ...response, entries: [{ ...a, ...delta }] })).toBeUndefined();
    }
    expect(councilVersionEntry(b, first, { ...response, entries: [a, a] })).toBeUndefined();
    expect(councilVersionEntry(b, { ...first, digest: next.digest }, response)).toBeUndefined();
  });
  it('keeps overall comments unpinned and out of the report while numbering the other marks in batch order', () => {
    const general = councilGeneralNote(1, '  Keep it concise  ');
    const point = { ...general, x: 0.1, y: 0.2, width: 0, height: 0, comment: 'Clarify' };
    expect(councilEntirePage(general)).toBe(true);
    expect(councilEntirePage(point)).toBe(false);
    const text = councilReviewText([general, point], 'ask', false, 'Cover', 1);
    expect(text).toContain('1. Page 1 (whole page) · Keep it concise\n2. Page 1 (10%, 20%) · Clarify');
    expect(councilReviewBatch([point], 'All pages', 4, 'revise', false, 'Cover', 2)).toEqual({
      text: councilReviewText([point], 'revise', false, 'Cover', 2) + '\n\nOverall: All pages', notes: [point],
    });
    expect(councilReviewBatch([], general.comment, 1, 'ask', true, '封面', 1).notes).toEqual([general]);
    const frame = councilReviewHtml('<h1>Header</h1>', [general, point]);
    expect(frame).toContain('[null,[0.1,0.2]]');
    expect(frame).not.toContain('Keep it concise');
    expect(frame).not.toContain('Clarify');
  });
  it('accepts only a selection, never a frame-supplied action, target or comment', () => {
    const a = { page: 1, x: 0.1, y: 0.2, width: 0.8, height: 0.2, selector: 'body>p:nth-child(1)', quote: '42' };
    const pick = (anchor: object) => councilAnchor({ type: 'council-pick', anchor });
    expect(pick({ ...a, comment: 'not the user', workId: 'forged' })).toEqual(a);
    for (const bad of [{ page: 2 }, { x: NaN }, { height: -1 }, { width: 1 }, { quote: 'a'.repeat(301) }, { selector: 'x[]' }]) expect(pick({ ...a, ...bad })).toBeUndefined();
    const notes = [{ ...a, comment: '解释数字' }, { ...a, page: 3, comment: '调整图例' }];
    expect(councilReviewText(notes, 'ask', true, '封面', 1)).toContain('不要修改');
    expect(councilReviewText(notes, 'revise', false, 'Cover', 2)).toContain('Page 3 “42” (10%, 20%) · 调整图例');
    const batch = councilReviewBatch(notes, '', 1, 'revise', true, '季度简报', 3);
    expect(batch.text).toContain('成果：季度简报 · V3');
    expect(batch.text).toContain('第 1 页「42」 (10%, 20%) · 解释数字');
    expect(batch.text).toContain('成果卡片');
    expect(batch.notes).toEqual(notes);
    const html = councilReviewHtml('</script><script>untrusted()</script>', notes);
    expect(html).not.toContain('<script>untrusted');
    const script = html.match(/<script>([\s\S]*?)<\/script>/)![1]!;
    expect(html).toContain(`script-src 'sha256-${createHash('sha256').update(script).digest('base64')}'`);
  });
  it('checks page types, raster limits and source identity before display', () => {
    // The host checks full decoding. Client validation checks framing and dimensions before rendering.
    const image = Buffer.from('ffd8ffc0000b0800c8010001011100ffd9', 'hex').toString('base64');
    const doc = { format: 'pptx', sourceDigest: first.digest, name: 'Slides.pptx', pages: [{ image, text: '第一页' }, { image, text: 'Page two' }] };
    expect(councilDocument(JSON.stringify(doc))).toEqual(doc);
    for (const delta of [{ pages: [] }, { name: '../private' }, { format: 'html' }, { sourceDigest: 'bad' }, { pages: [{ image: 'https://invalid', text: '' }] }, { pages: [{ image, text: '字'.repeat(1400) }] }]) expect(councilDocument(JSON.stringify({ ...doc, ...delta }))).toBeUndefined();
  });
});

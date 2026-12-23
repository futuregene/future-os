/** Readable body for an action response: pretty JSON when it parses, raw text otherwise. */
export function formatActionResultBody(body: string): string {
  const trimmed = body.trim();
  if (!trimmed)
    return "";
  try {
    return JSON.stringify(JSON.parse(trimmed), null, 2);
  }
  catch {
    return body;
  }
}

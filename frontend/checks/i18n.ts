function inventory(value: unknown, path = ""): string[] {
  if (typeof value === "string") {
    if (!value.trim() || /\b(?:rome|opencode|google|gemini|openai|anthropic)\b|https?:\/\//i.test(value))
      throw Error("PV04 unexpected built-in copy at " + path);
    const variables = [...value.matchAll(/{{\s*([^{}]+?)\s*}}/g)].map(m => m[1]).sort();
    return [JSON.stringify([path, variables])];
  }
  if (!value || typeof value !== "object" || Array.isArray(value)) throw Error("Invalid resource " + path);
  return Object.entries(value).flatMap(([key, child]) => inventory(child, path + "/" + key)).sort();
}

export function verifyCopy(en: unknown, zh: unknown) {
  if (JSON.stringify(inventory(en)) !== JSON.stringify(inventory(zh)))
    throw Error("PV04 language keys or placeholders differ");
}

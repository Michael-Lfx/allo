export interface ActionArgSchema {
  type?: string | string[];
  default?: unknown;
  enum?: unknown[];
  description?: string;
}
export interface ActionInputSchema {
  properties?: Record<string, ActionArgSchema>;
  required?: string[];
}

function schemaTypes(prop: ActionArgSchema): string[] {
  if (Array.isArray(prop.type)) {
    return prop.type.filter((t): t is string => typeof t === "string");
  }
  return typeof prop.type === "string" ? [prop.type] : [];
}

function placeholderFor(prop: ActionArgSchema): unknown {
  if (prop.default !== undefined) return prop.default;
  if (Array.isArray(prop.enum) && prop.enum.length > 0) return prop.enum[0];
  switch (schemaTypes(prop)[0]) {
    case "number":
    case "integer":
      return 0;
    case "boolean":
      return false;
    case "array":
      return [];
    case "object":
      return {};
    default:
      return "";
  }
}

/** Build starter args for an action: every required property with a
 * placeholder value (schema default, first enum value, or the type's zero
 * value). Pretty-printed so it drops straight into the args textarea. */
export function buildArgsTemplate(schema: ActionInputSchema | null | undefined): string {
  const properties = schema?.properties ?? {};
  const template: Record<string, unknown> = Object.create(null);
  for (const name of schema?.required ?? []) {
    template[name] = Object.hasOwn(properties, name) ? placeholderFor(properties[name]) : "";
  }
  if (Object.keys(template).length === 0) return "{}";
  return JSON.stringify(template, null, 2);
}
/** Human-readable type label ("string", "number | string") for the args help
 * panel. */
export function describeArgType(prop: ActionArgSchema): string {
  const types = schemaTypes(prop);
  return types.length > 0 ? types.join(" | ") : "any";
}

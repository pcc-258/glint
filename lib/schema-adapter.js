/**
 * Convert a `ParameterSchemaSpec` property map (the `required: true` marker
 * style used in tool-schemas.js) into the raw JSON Schema shape that
 * `tools.register()` validates.
 *
 * Keeping the compact authoring form in one file makes the 20 tool definitions
 * readable; this adapter is the single place that knows the wire shape.
 */
export function toJsonSchema(spec) {
  const properties = {}
  const required = []
  for (const [key, value] of Object.entries(spec)) {
    const { required: isRequired, ...node } = value
    properties[key] = convertNode(node)
    if (isRequired) required.push(key)
  }
  const schema = { type: 'object', properties, additionalProperties: false }
  if (required.length > 0) schema.required = required
  return schema
}

function convertNode(node) {
  if (node == null || typeof node !== 'object') return node
  if (Array.isArray(node)) return node.map(convertNode)
  const out = {}
  for (const [key, value] of Object.entries(node)) {
    if (key === 'items') out.items = convertNode(value)
    else if (key === 'properties') {
      out.properties = {}
      for (const [propKey, propValue] of Object.entries(value)) {
        out.properties[propKey] = convertNode(propValue)
      }
    } else out[key] = value
  }
  return out
}

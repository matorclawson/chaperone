"""Validate the JSON Schema subset used by the checked-in fixtures."""

import datetime
import re
import uuid

ANNOTATIONS = {"$schema", "$id", "$defs", "title", "description", "default", "discriminator"}
TYPES = {"object": dict, "array": list, "string": str, "boolean": bool, "null": type(None),
         "integer": int, "number": (int, float)}


def valid(value, schema, top):
    for key, rule in schema.items():
        if key in ANNOTATIONS or key.startswith("x-") or key in ("then", "else"):
            continue
        if key == "$ref":
            ok = valid(value, top["$defs"][rule.rsplit("/", 1)[1]], top)
        elif key == "type":
            ok = isinstance(value, TYPES[rule]) and not (isinstance(value, bool) and rule != "boolean")
        elif key == "const":
            ok = value == rule and type(value) is type(rule)
        elif key == "enum":
            ok = any(value == r and type(value) is type(r) for r in rule)
        elif key in ("anyOf", "oneOf"):
            hits = sum(valid(value, s, top) for s in rule)
            ok = hits >= 1 if key == "anyOf" else hits == 1
        elif key == "allOf":
            ok = all(valid(value, s, top) for s in rule)
        elif key == "if":
            branch = "then" if valid(value, rule, top) else "else"
            ok = valid(value, schema.get(branch, {}), top)
        elif key == "not":
            ok = not valid(value, rule, top)
        elif key == "required":
            ok = not isinstance(value, dict) or all(k in value for k in rule)
        elif key == "dependentRequired":
            ok = not isinstance(value, dict) or all(
                k in value for name, needs in rule.items() if name in value for k in needs)
        elif key == "properties":
            ok = not isinstance(value, dict) or all(
                valid(value[k], s, top) for k, s in rule.items() if k in value)
        elif key == "additionalProperties" and rule is False:
            ok = not isinstance(value, dict) or set(value) <= set(schema.get("properties", {}))
        elif key == "items":
            ok = not isinstance(value, list) or all(valid(v, rule, top) for v in value)
        elif key in ("minItems", "maxItems"):
            ok = not isinstance(value, list) or (
                len(value) >= rule if key == "minItems" else len(value) <= rule)
        elif key in ("minLength", "maxLength"):
            ok = not isinstance(value, str) or (
                len(value) >= rule if key == "minLength" else len(value) <= rule)
        elif key in ("minimum", "maximum"):
            ok = isinstance(value, bool) or not isinstance(value, (int, float)) or (
                value >= rule if key == "minimum" else value <= rule)
        elif key == "pattern":
            ok = not isinstance(value, str) or re.search(rule, value) is not None
        elif key == "format":
            ok = not isinstance(value, str) or well_formed(value, rule)
        else:
            raise SystemExit(f"unsupported schema keyword: {key}")
        if not ok:
            return False
    return True


def well_formed(value, kind):
    parse = {"date-time": instant,
             "date": datetime.date.fromisoformat, "uuid": uuid.UUID}[kind]
    try:
        parse(value)
        return True
    except ValueError:
        return False


def instant(text):
    """Whole UTC seconds and the full fractional part in sortable form."""
    parts = re.fullmatch(
        r"([0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2})"
        r"(?:\.([0-9]+))?(Z|[+-][0-9]{2}:[0-9]{2})", text
    )
    if parts is None:
        raise ValueError(text)
    second, fraction, offset = parts.groups()
    whole = datetime.datetime.fromisoformat(second)
    offset_seconds = 0
    if offset != "Z":
        hours, minutes = int(offset[1:3]), int(offset[4:6])
        if hours > 23 or minutes > 59:
            raise ValueError(text)
        offset_seconds = (hours * 60 + minutes) * 60
        if offset[0] == "-":
            offset_seconds = -offset_seconds
    seconds = (
        whole.toordinal() * 86400 + whole.hour * 3600 + whole.minute * 60
        + whole.second - offset_seconds
    )
    return seconds, (fraction or "").rstrip("0")

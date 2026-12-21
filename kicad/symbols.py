"""Turn a selected single-unit KiCad definition into a native paste selection."""
import json
from pathlib import Path
import re
import uuid
import math
from functools import lru_cache


def quote(text):
    return json.dumps(str(text).replace("\0", "").replace("\r", " ").replace("\n", " "),
                      ensure_ascii=False)


def definition(source, name, library):
    path = Path(source).resolve(strict=True)
    stat = path.stat()
    return _definition(path, name, library, stat.st_mtime_ns, stat.st_size, stat.st_ino)


@lru_cache(maxsize=64)
def _definition(source, name, library, mtime_ns, size, inode):
    # Only immutable library text is shared. Rebuild fields and UUIDs for every paste.
    # Keep KiCad's original pin and drawing syntax, including quoted parentheses.
    text = Path(source).read_text(encoding="utf-8-sig")
    match = re.search(r'(?m)^[ \t]*\(symbol\s+' + re.escape(quote(name)) + r'(?=\s|\))', text)
    if not match:
        raise ValueError(f"符号库中找不到 {library}:{name}，请刷新原生索引")
    depth = 1
    for token in re.finditer(r'"(?:\\.|[^"\\])*"|[()]', text[match.end():]):
        if token[0] == "(":
            depth += 1
        elif token[0] == ")":
            depth -= 1
            if not depth:
                body = text[match.end():match.end() + token.end()]
                break
    else:
        raise ValueError("符号定义不完整")
    if re.search(r'\(extends\s', body):
        raise ValueError("当前版本无法展开继承符号，请绑定独立原生符号")
    if any(int(unit) > 1 for unit in re.findall(r'\(symbol\s+"[^"]+_(\d+)_\d+"', body)):
        raise ValueError("多单元符号尚未支持自动放置")
    prefix = re.search(r'\(property\s+"Reference"\s+"([^"]+)"', body)
    if not prefix:
        raise ValueError("符号缺少位号前缀")
    pins = list(dict.fromkeys(re.findall(r'\(number\s+"([^"]+)"', body)))
    if not pins:
        raise ValueError("符号没有可识别引脚")
    return "(symbol " + quote(f"{library}:{name}") + body, prefix[1].rstrip("?"), tuple(pins)


def _field(x, y, angle=0, align="", size="1.27 1.27"):
    # Library coordinates use Y up. The schematic selection uses Y down.
    justify = f" (justify {align})" if align else ""
    return (f"(at {x:g} {-y if y else 0:g} {angle:g}) "
            f"(effects (font (size {size})){justify})")


def _right_pair(x, y=0):
    return {"Reference": _field(x, y + 1.27, align="left"),
            "Value": _field(x, y - 1.27, align="left")}


def _library_field(lib, key):
    # Copy only geometry and typography, never field content or visibility.
    match = re.search(r'\(property\s+"' + key + r'"\s+"(?:\\.|[^"\\])*"\s*'
                      r'\(at\s+([-\d.]+)\s+([-\d.]+)\s+([-\d.]+)\)', lib)
    if not match:
        return None
    x, y, angle = map(float, match.groups())
    if not all(map(math.isfinite, (x, y, angle))):
        return None
    text = re.split(r'\(property\s|\(symbol\s', lib[match.end():match.end()+600], maxsplit=1)[0]
    align = re.search(r'\(justify\s+((?:left|right|top|bottom)(?:\s+(?:top|bottom))?)\)', text)
    size = re.search(r'\(size\s+([\d.]+\s+[\d.]+)\)', text)
    return _field(x, y, angle, align[1] if align else "", size[1] if size else "1.27 1.27")


HORIZONTAL_RESISTORS = {"Device:R", "Device:R_US"}


def field_layout(lib, symbol):
    if symbol in HORIZONTAL_RESISTORS:
        # KiCad stores text angles relative to the rotated symbol.
        return {"Reference": _field(0, 6.35, 90), "Value": _field(0, 3.81, 90)}
    if symbol == "Device:L":
        return _right_pair(2.54)
    if not symbol.startswith("lcsc-picker:"):
        native = {key: _library_field(lib, key) for key in ("Reference", "Value")}
        if all(native.values()) and native["Reference"] != native["Value"]:
            return native
    # Converted and older cached fragments can contain fixed ±2.54 mm
    # placeholders. Include terminal positions as well as the drawn body.
    pins = [(float(x), float(y)) for x, y in re.findall(
        r'\(pin\s+\S+\s+\S+\s+\(at\s+([-\d.]+)\s+([-\d.]+)', lib)]
    points = pins + [(float(x), float(y)) for x, y in re.findall(
        r'\((?:start|end|xy|mid)\s+([-\d.]+)\s+([-\d.]+)\)', lib)]
    for x, y, r in re.findall(r'\(center\s+([-\d.]+)\s+([-\d.]+)\)\s*\(radius\s+([\d.]+)\)', lib):
        points.extend((float(x)+d, float(y)+d) for d in (-float(r), float(r)))
    xs, ys = zip(*(points or [(0, 0)]))
    left, right, top, bottom = min(xs), max(xs), max(ys), min(ys)
    if len(pins) == 2:
        if re.search(r'\(property\s+"Reference"\s+"R\??"', lib):
            return {"Reference": _field((left+right)/2, top + 5.08),
                    "Value": _field((left+right)/2, top + 2.54)}
        if abs(pins[0][0] - pins[1][0]) < .01:
            return _right_pair(right + 1.905, (top + bottom) / 2)
        if abs(pins[0][1] - pins[1][1]) < .01:
            center = (left + right) / 2
            return {"Reference": _field(center, top + 1.905),
                    "Value": _field(center, bottom - 1.905)}
    return {"Reference": _field(left, top + 4.445, align="left"),
            "Value": _field(left, top + 1.905, align="left")}


def selection_from_library(part, symbol, footprint, source, value=None):
    library, name = symbol.split(":", 1)
    lib, prefix, pins = definition(source, name, library)
    fields = {
        "Reference": prefix + "?", "Value": value or part["mpn"] or part["lcsc"],
        "Footprint": footprint, "Datasheet": part["datasheet"],
        "Description": part["description"], "LCSC": part["lcsc"], "MPN": part["mpn"],
        "Manufacturer": part["manufacturer"], "Library Type": part["library_type"],
    }
    angle = 90 if symbol in HORIZONTAL_RESISTORS else 0
    rows = [f"(lib_symbols {lib})", f"(symbol (lib_id {quote(symbol)}) (at 0 0 {angle}) (unit 1)",
            f'(in_bom yes) (on_board yes) (fields_autoplaced yes) (uuid "{uuid.uuid4()}")']
    layout = field_layout(lib, symbol)
    for key, content in fields.items():
        style = layout.get(key, "(at 0 0 0) (hide yes) (effects (font (size 1.27 1.27)))")
        rows.append(f'(property {quote(key)} {quote(content)} {style})')
    rows.extend(f'(pin {quote(n)} (uuid "{uuid.uuid4()}"))' for n in pins)
    return "\n".join(rows) + "\n)\n"

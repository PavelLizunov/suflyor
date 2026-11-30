"""Adapter for the JSON model catalogue exposed by Strata Terminal 0.2.23.

"models list --installed --json" enumerates existing configurations. The
strata_models tool also knows the download variants, their fit and the signed
feed. Use those same upstream objects so the screen and installer agree.
"""
import contextlib
import json
import os
import subprocess
from pathlib import Path
import sys

root = Path.cwd()
sys.path.insert(0, str(root))
from strata_cli import PRODUCT_VERSION, update_cmd
from strata_control import engine_component, feed_models, shape_engine
from tools.strata_mcp import Strata, Tools

if PRODUCT_VERSION != "0.2.23":
    sys.exit(1)


def engine_for(family, definition, engines):
    shape = {"inkling-2-mini": shape_engine.INKLING_SHAPE,
             "hy4-flash": shape_engine.HY4_SHAPE}.get(family)
    if not shape:
        shape = definition.get("shape") or shape_engine.shape_of_family(family)
    if shape not in engines:
        try:
            engines[shape] = (engine_component.resolve(shape_engine.root(shape),
                              component_id=shape_engine.component_id(shape)) if shape
                              else engine_component.resolve())
        except engine_component.EngineMissing:
            engines[shape] = None
    return engines[shape]


def gguf_sources(setup, family, definition, model):
    # Compare only published Hub files. A mirror or a private source from the
    # environment must never become catalogue metadata.
    if definition.get("hf") and definition.get("file"):
        base = setup.model_hf(definition, model)
        urls = [base + setup.model_file(definition, model, i)
                for i in range(1, setup.model_shards(definition, model) + 1)]
    elif family == "inkling-2-mini":
        from strata_control import inkling_family
        urls = [url for name in inkling_family.files_of(model, vision=False)
                if name.lower().endswith(".gguf")
                for source in inkling_family.sources_for(name, env={})
                for url in inkling_family.urls_for(name, source)]
    else:
        return []
    return [url for url in urls if url.startswith("https://huggingface.co/")
            and url.endswith(".gguf") and "/resolve/" in url]


def catalogue(terminal, tools):
    setup = terminal.setup_module()
    if setup is None:
        raise ValueError("The installation has no supported model tables")
    feed = feed_models.load(update_cmd.default_feed(), timeout=5)
    if feed.models:
        feed_models.apply(setup._SetupTables(), feed.models, setup.feed_engine_families())
    inventory = tools.strata_models()
    recommendation = inventory.get("recommendation") or {}
    hardware = terminal.hardware()
    cards = terminal.engine_gpus(hardware)
    card = max(cards, key=lambda g: (round(g["vram_gb"]), -g.get("index", 0)), default={})
    backend = {"amd": "hip", "nvidia": "cuda"}.get(card.get("vendor"))
    rows = []
    engines = {}
    for group in inventory["families"]:
        family = group["family"]
        definition = setup.FAMILIES.get(family, {}) or setup.OWN_PATH_FAMILIES.get(family, {})
        engine = engine_for(family, definition, engines)
        for size in group["sizes"]:
            if not size.get("offered", True):
                continue
            minimum = size.get("engine_min")
            compatible = bool(backend and engine and engine.backend == backend
                              and group.get("available", True)
                              and size.get("on_this_pc")
                              and os.access(root, os.W_OK)
                              and (not definition.get("ready") or engine.backend == "cuda")
                              and (not minimum or engine_component._version_key(engine.version)
                                   >= engine_component._version_key(minimum)))
            recommended = (recommendation.get("family"), recommendation.get("model")) == (family, size["model"])
            # With no engine yet, offer the exact variant upstream setup recommends
            # for the detected card. setup.py installs its matching component.
            if engine is None and recommended and backend and size.get("on_this_pc") and group.get("available", True):
                compatible = os.access(root, os.W_OK) and (not definition.get("ready") or backend == "cuda")
            if family == "hy4-flash":
                from strata_control import hy4_family
                compatible = compatible and bool(hy4_family.sources())
            rows.append(dict(id=size["id"], title=group["title"], family=family,
                             model=size["model"], gb=size["download_gb"],
                             fit=size.get("on_this_pc") or "", compatible=compatible,
                             recommended=recommended, hub_files=gguf_sources(setup, family, definition, size["model"]),
                             gpu=card.get("index") if card else None,
                             backend=(engine.backend if engine else backend) if compatible else ""))
    return dict(feed=feed.via, rows=rows)


def main():
    terminal = Strata(root)
    tools = Tools(terminal)
    with contextlib.redirect_stdout(sys.stderr):
        result = catalogue(terminal, tools)
    if sys.argv[1] == "list":
        print(json.dumps(result))
        return
    family, model, data = sys.argv[2:5]
    row = next(r for r in result["rows"] if r["family"] == family and r["model"] == model)
    if not row["compatible"] or (root / ("strata-" + row["id"] + ".json")).exists():
        raise ValueError("Model or engine availability changed")
    # Keep room for the live recognizer. Start with the context recommended
    # for this card, capped at 16K for a meeting window.
    recommendation = terminal.recommend(terminal.hardware())
    context = min(int(recommendation.get("context") or 8192), 16384)
    plan, args = tools.install_plan(family, model, context, "no", None, row.get("gpu"), None,
                                    row["backend"], None, 8090, data or None)
    if plan.get("disk_short"):
        raise ValueError("Not enough free disk space")
    sys.exit(subprocess.call([sys.executable, "-u", str(root / "setup.py"), *args]))


if __name__ == "__main__":
    main()

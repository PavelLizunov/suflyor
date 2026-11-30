"""Apply the measured upstream changes to a copy of the existing run config."""
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path.cwd()))
from strata_control import presets, tune_knobs


def materialize(cfg, measured, model_name):
    knobs = measured.get("args") or {}
    env = measured.get("env") or {}
    sampling = measured.get("per_request") or {}
    if not all(isinstance(part, dict) for part in (knobs, env, sampling)):
        raise ValueError("Invalid tuner result")
    choices = presets.choices_from_config(cfg)
    ctx = tune_knobs.Context(context_tokens=choices.get("context") or 32768,
                             family=choices.get("family") or "flash-next")
    prohibited, outside_sweep = tune_knobs.check_setting_parts(knobs, env, ctx)
    if prohibited or outside_sweep:
        raise ValueError("Settings outside the measured tuning range")
    # Keep the run file's resolved model ID even if its old filename supplied it.
    output = dict(cfg)
    output["model_name"] = model_name
    output["args"] = tune_knobs.apply_to_argv(list(cfg["args"]), knobs)
    if env:
        output["env"] = tune_knobs.apply_to_env(dict(cfg.get("env") or {}), env)
    if sampling:
        options = dict(cfg.get("sampling") or {})
        options["strata_tune"] = {**(options.get("strata_tune") or {}),
                                  **{k: v for k, v in sampling.items() if v is not None}}
        output["sampling"] = options
    return output


if __name__ == "__main__":
    config = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8-sig"))
    settings = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))
    print(json.dumps(materialize(config, settings, sys.argv[3])))

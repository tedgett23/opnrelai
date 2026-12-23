#!/usr/bin/env python3
"""Rebuilds crates/opnrelai/src/catalog.json: prices and limits for OpenAI and Anthropic models.

Source: the price list maintained by the LiteLLM project (MIT licence). Prices are USD per million tokens.
"""
import json, pathlib, re, sys, urllib.request

URL = "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json"
FIELDS = {
    "input": "input_cost_per_token",
    "output": "output_cost_per_token",
    "cache_read": "cache_read_input_token_cost",
    "cache_write": "cache_creation_input_token_cost",
    "cache_write_1h": "cache_creation_input_token_cost_above_1hr",
}


def price(m, suffix=""):
    out = {k: round(m[f + suffix] * 1e6, 6) for k, f in FIELDS.items() if isinstance(m.get(f + suffix), (int, float))}
    return out if "input" in out else None


def main():
    if len(sys.argv) > 1:
        source = json.load(open(sys.argv[1]))
    else:
        source = json.load(urllib.request.urlopen(URL))
    out = {"openai": {}, "anthropic": {}}
    for name, m in source.items():
        provider = {"text-completion-openai": "openai"}.get(m.get("litellm_provider"), m.get("litellm_provider"))
        if provider not in out or m.get("mode") not in ("chat", "responses", "completion", "embedding") or "/" in name:
            continue
        p = price(m)
        if not p:
            continue
        # Some models charge more for the whole request once the prompt passes a size.
        tiers = [re.fullmatch(r"input_cost_per_token_above_(\d+)k_tokens", k) for k in m]
        sizes = sorted(int(t[1]) for t in tiers if t)
        if sizes:
            p["long"] = {"above": sizes[0] * 1000, **price(m, f"_above_{sizes[0]}k_tokens")}
        entry = {"price": p}
        if isinstance(m.get("max_output_tokens"), int):
            entry["max_output"] = m["max_output_tokens"]
        effort = m.get("supports_output_config") if provider == "anthropic" else m.get("supports_reasoning")
        if effort:
            entry["effort"] = True
        if m.get("supports_sampling_params") is False or (provider == "openai" and effort):
            entry["no_sampling"] = True
        out[provider][name] = entry
    path = pathlib.Path(__file__).parent.parent / "crates/opnrelai/src/catalog.json"
    lines = [f'"{p}": {{\n' + ",\n".join(f"{json.dumps(k)}: {json.dumps(v)}" for k, v in sorted(ms.items())) + "\n}" for p, ms in out.items()]
    path.write_text("{\n" + ",\n".join(lines) + "\n}\n")
    print({p: len(ms) for p, ms in out.items()})


main()

"""Render the standalone Arena upload with the selected Bench model's replay policy."""

import argparse
from pathlib import Path

import yaml


def render(profile):
    llm = yaml.safe_load(profile.read_text())["llm"]
    provider = llm["custom_providers"][llm["provider"]]
    model, = [item for item in provider["models"] if item["id"] == llm["model"]]
    source = Path(__file__).with_name("arena_agent.py").read_text()
    if "reasoning_replay" in model:
        key = (provider["protocol"], model["id"])
        source += f"\nMODEL_REPLAY[{key!r}] = {model['reasoning_replay']!r}\n"
    return source


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", type=Path)
    print(render(parser.parse_args().profile), end="")

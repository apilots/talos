"""Shared loopback provider configuration for model-backed E2E scenarios."""
import os
import urllib.parse


def apply_mock_config(config):
    if os.environ.get("TALOS_E2E_CASE_MODEL_MODE") != "mock":
        return
    mock_url = (os.environ.get("TALOS_E2E_MOCK_LLM_URL") or "").strip().rstrip("/")
    parsed = urllib.parse.urlparse(mock_url)
    if parsed.scheme != "http" or parsed.hostname not in ("127.0.0.1", "localhost") or not parsed.port:
        raise SystemExit("mock-migrated case requires local loopback TALOS_E2E_MOCK_LLM_URL")

    data = config
    llm = data.get("llm") if isinstance(data, dict) else None
    if not isinstance(llm, dict):
        raise SystemExit("mock-migrated case requires an llm configuration mapping")

    rewritten_providers = set()
    for provider_name, provider_cfg in llm.items():
        if provider_name == "custom_providers":
            if provider_cfg is None:
                continue
            if not isinstance(provider_cfg, dict):
                raise SystemExit("unsupported llm.custom_providers configuration in mock mode")
            for custom_name, custom_cfg in provider_cfg.items():
                if not isinstance(custom_cfg, dict):
                    raise SystemExit(f"unsupported custom provider entry in mock mode: {custom_name}")
                custom_cfg["base_url"] = f"{mock_url}/custom/{custom_name}"
                if custom_cfg.get("api_key") is not None:
                    custom_cfg["api_key"] = "talos-e2e-mock-key"
                rewritten_providers.add(custom_name)
        elif isinstance(provider_cfg, dict) and ("base_url" in provider_cfg or "models" in provider_cfg):
            provider_cfg["base_url"] = f"{mock_url}/{provider_name}"
            if provider_name != "ollama" or provider_cfg.get("api_key") is not None:
                provider_cfg["api_key"] = "talos-e2e-mock-key"
            rewritten_providers.add(provider_name)

    agent_cfg = data.get("agent") if isinstance(data.get("agent"), dict) else {}
    referenced_providers = [llm.get("provider")]
    inner_cfg = agent_cfg.get("inner_model")
    if isinstance(inner_cfg, dict):
        referenced_providers.append(inner_cfg.get("provider"))
    compaction_model = (agent_cfg.get("kernel") or {}).get("compaction", {}).get("model")
    if isinstance(compaction_model, dict):
        referenced_providers.append(compaction_model.get("provider"))
    for ref_provider in referenced_providers:
        if ref_provider and ref_provider not in rewritten_providers:
            raise SystemExit(f"unsupported model route provider in mock mode: {ref_provider}")

import { filterAppServerEnvironment } from "@talos/sdk-app-server/desktop-main";

export interface ShellEnvironmentOptions {
  baseEnv: NodeJS.ProcessEnv;
  packagedResourcesPath?: string | null;
}

export { filterAppServerEnvironment };

export function resolveAppServerEnvironment(options: ShellEnvironmentOptions): NodeJS.ProcessEnv {
  const env = filterAppServerEnvironment(options.baseEnv);
  if (options.packagedResourcesPath) {
    env.TALOS_RESOURCE_DIR ??= options.packagedResourcesPath;
  }
  return env;
}

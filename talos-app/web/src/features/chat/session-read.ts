import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";
import { i18n } from "@/shared/i18n/setup";

function isReadConflict(error: unknown) {
  return error instanceof TalosApiError && error.code === AppProtocol.ErrorCode.Conflict && !error.apiError.localization;
}

export function retrySessionRead(count: number, error: unknown) {
  if (error instanceof TalosApiError && error.apiError.localization) return false;
  return count < 1 && (isServiceUnavailable(error) || isReadConflict(error));
}

export function sessionReadErrorMessage(error: unknown, fallback: string) {
  if (error instanceof TalosApiError && error.apiError.localization) {
    return userVisibleErrorMessage(error, fallback);
  }
  if (isReadConflict(error)) return i18n.t("errors:sessionReadConflict");
  if (error instanceof TalosApiError && error.code === AppProtocol.ErrorCode.ServiceUnavailable) {
    return i18n.t("errors:sessionUnavailable");
  }
  if (isServiceUnavailable(error) ||
      (error instanceof TalosApiError && error.code === AppProtocol.ErrorCode.InternalError)) {
    return fallback;
  }
  return userVisibleErrorMessage(error, fallback);
}

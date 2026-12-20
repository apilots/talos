import { AppProtocol, TalosApiError } from "@talos/sdk-browser";
import { isServiceUnavailable } from "@/shared/api/is-service-unavailable";
import { userVisibleErrorMessage } from "@/shared/i18n/apiErrorMessage";

export function retrySessionRead(count: number, error: unknown) {
  return count < 1 && isServiceUnavailable(error);
}

export function sessionReadErrorMessage(error: unknown, fallback: string) {
  if (error instanceof TalosApiError && error.apiError.localization) {
    return userVisibleErrorMessage(error, fallback);
  }
  if (isServiceUnavailable(error) ||
      (error instanceof TalosApiError && error.code === AppProtocol.ErrorCode.InternalError)) {
    return fallback;
  }
  return userVisibleErrorMessage(error, fallback);
}

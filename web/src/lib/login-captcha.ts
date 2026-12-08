export type CaptchaErrorReason = 'required' | 'invalid' | 'expired' | 'rate_limited'

export interface LoginErrorLike {
  status: number
  serverMessage?: string
  retryAfterSeconds?: number
  captchaRequired?: boolean
  captchaError?: CaptchaErrorReason
}

export interface LoginErrorDecision {
  titleKey?:
    | 'loginWrong'
    | 'loginLocked'
    | 'loginCaptchaInvalid'
    | 'loginCaptchaExpired'
    | 'loginCaptchaRequiredTitle'
    | 'loginCaptchaTooFast'
  hintKey?:
    | 'loginWrongHint'
    | 'loginWrongCaptchaHint'
    | 'loginCaptchaInvalidHint'
    | 'loginCaptchaExpiredHint'
    | 'loginCaptchaRequiredHint'
    | 'loginLockedNetworkHint'
    | 'loginLockedHint'
    | 'loginTryLater'
  hintParams?: { minutes?: number; seconds?: number }
  invalidField?: 'credentials' | 'captcha'
  showCaptcha: boolean
  refreshCaptcha: boolean
  focusCaptcha: boolean
  lockedSecs?: number
  fallbackDescribe?: boolean
}

export function classifyLoginError(error: LoginErrorLike): LoginErrorDecision {
  if (error.status === 401) {
    if (error.captchaError === 'invalid') {
      return {
        titleKey: 'loginCaptchaInvalid',
        hintKey: 'loginCaptchaInvalidHint',
        invalidField: 'captcha',
        showCaptcha: true,
        refreshCaptcha: true,
        focusCaptcha: true,
      }
    }
    if (error.captchaError === 'expired') {
      return {
        titleKey: 'loginCaptchaExpired',
        hintKey: 'loginCaptchaExpiredHint',
        invalidField: 'captcha',
        showCaptcha: true,
        refreshCaptcha: true,
        focusCaptcha: true,
      }
    }
    if (error.captchaError === 'required') {
      return {
        titleKey: 'loginCaptchaRequiredTitle',
        hintKey: 'loginCaptchaRequiredHint',
        invalidField: 'captcha',
        showCaptcha: true,
        refreshCaptcha: true,
        focusCaptcha: true,
      }
    }
    if (error.captchaRequired) {
      return {
        titleKey: 'loginWrong',
        hintKey: 'loginWrongCaptchaHint',
        invalidField: 'credentials',
        showCaptcha: true,
        refreshCaptcha: true,
        focusCaptcha: false,
      }
    }
    return {
      titleKey: 'loginWrong',
      hintKey: 'loginWrongHint',
      invalidField: 'credentials',
      showCaptcha: false,
      refreshCaptcha: false,
      focusCaptcha: false,
    }
  }

  if (error.status === 429) {
    if (error.captchaError === 'rate_limited') {
      const seconds = Math.max(1, error.retryAfterSeconds ?? 1)
      return {
        titleKey: 'loginCaptchaTooFast',
        hintKey: 'loginLockedHint',
        hintParams: { seconds },
        invalidField: 'captcha',
        showCaptcha: true,
        refreshCaptcha: false,
        focusCaptcha: true,
      }
    }
    const lockedSecs = Math.max(1, error.retryAfterSeconds ?? 900)
    const minutes = Math.max(1, Math.ceil(lockedSecs / 60))
    return {
      titleKey: 'loginLocked',
      hintKey: 'loginLockedNetworkHint',
      hintParams: { minutes },
      showCaptcha: false,
      refreshCaptcha: false,
      focusCaptcha: false,
      lockedSecs,
    }
  }

  return {
    showCaptcha: false,
    refreshCaptcha: false,
    focusCaptcha: false,
    fallbackDescribe: true,
  }
}

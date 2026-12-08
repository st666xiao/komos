import assert from 'node:assert/strict'
import { test } from 'node:test'
import { classifyLoginError } from './login-captcha.ts'

test('普通 401 不触发验证码，标红账号密码', () => {
  assert.deepEqual(
    classifyLoginError({ status: 401, captchaRequired: false }),
    {
      titleKey: 'loginWrong',
      hintKey: 'loginWrongHint',
      invalidField: 'credentials',
      showCaptcha: false,
      refreshCaptcha: false,
      focusCaptcha: false,
    },
  )
})

test('401 带 captchaRequired 且无错误原因时，提示下次填写并刷新验证码', () => {
  assert.deepEqual(
    classifyLoginError({ status: 401, captchaRequired: true }),
    {
      titleKey: 'loginWrong',
      hintKey: 'loginWrongCaptchaHint',
      invalidField: 'credentials',
      showCaptcha: true,
      refreshCaptcha: true,
      focusCaptcha: false,
    },
  )
})

test('401 captchaError=invalid 时提示验证码不对、标红验证码、刷新并聚焦', () => {
  assert.deepEqual(
    classifyLoginError({ status: 401, captchaRequired: true, captchaError: 'invalid' }),
    {
      titleKey: 'loginCaptchaInvalid',
      hintKey: 'loginCaptchaInvalidHint',
      invalidField: 'captcha',
      showCaptcha: true,
      refreshCaptcha: true,
      focusCaptcha: true,
    },
  )
})

test('401 captchaError=expired 时提示验证码过期、标红验证码、刷新并聚焦', () => {
  assert.deepEqual(
    classifyLoginError({ status: 401, captchaRequired: true, captchaError: 'expired' }),
    {
      titleKey: 'loginCaptchaExpired',
      hintKey: 'loginCaptchaExpiredHint',
      invalidField: 'captcha',
      showCaptcha: true,
      refreshCaptcha: true,
      focusCaptcha: true,
    },
  )
})

test('401 captchaError=required 时提示填写验证码并刷新聚焦', () => {
  assert.deepEqual(
    classifyLoginError({ status: 401, captchaRequired: true, captchaError: 'required' }),
    {
      titleKey: 'loginCaptchaRequiredTitle',
      hintKey: 'loginCaptchaRequiredHint',
      invalidField: 'captcha',
      showCaptcha: true,
      refreshCaptcha: true,
      focusCaptcha: true,
    },
  )
})

test('429 无 captchaRequired 时进入硬锁状态并隐藏验证码', () => {
  assert.deepEqual(
    classifyLoginError({ status: 429, captchaRequired: false, retryAfterSeconds: 900 }),
    {
      titleKey: 'loginLocked',
      hintKey: 'loginLockedNetworkHint',
      hintParams: { minutes: 15 },
      showCaptcha: false,
      refreshCaptcha: false,
      focusCaptcha: false,
      lockedSecs: 900,
    },
  )
})

test('429 captchaError=rate_limited 时提示换得太频繁且不锁死提交', () => {
  assert.deepEqual(
    classifyLoginError({
      status: 429,
      captchaRequired: true,
      captchaError: 'rate_limited',
      retryAfterSeconds: 42,
    }),
    {
      titleKey: 'loginCaptchaTooFast',
      hintKey: 'loginLockedHint',
      hintParams: { seconds: 42 },
      invalidField: 'captcha',
      showCaptcha: true,
      refreshCaptcha: false,
      focusCaptcha: true,
    },
  )
})

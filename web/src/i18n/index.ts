import { zh, zhErrors } from './zh'

const locale = { messages: zh, errors: zhErrors }
type Key = keyof typeof zh

type Fields<Message> = Message extends `${string}{${infer Name}}${infer Rest}`
  ? Name | Fields<Rest>
  : never

export function t<K extends Key>(
  key: K,
  ...args: [Fields<(typeof zh)[K]>] extends [never]
    ? []
    : [params: Record<Fields<(typeof zh)[K]>, string | number>]
): string {
  const params = args[0] as Record<string, string | number> | undefined
  return locale.messages[key].replace(/\{(\w+)\}/g, (match, name: string) => String(params?.[name] ?? match))
}

export function translatedError(message: string): string | undefined {
  return Object.hasOwn(locale.errors, message) ? locale.errors[message] : undefined
}

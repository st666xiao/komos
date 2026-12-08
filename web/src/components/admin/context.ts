import type { InjectionKey, Ref, ShallowRef } from 'vue'
import type { ManagedLibrary, ServerSettings } from '../../api/admin'
import type { Checkup } from '../../api/adminCheckup'
import type { ServerEvents } from '../../api/sse'
import { t } from '../../i18n'

export const adminContext: InjectionKey<{
  libraries: ShallowRef<ManagedLibrary[] | undefined>
  settings: ShallowRef<ServerSettings | undefined>
  settingsError: Ref<string>
  checkup: ShallowRef<Checkup | undefined>
  queue: ShallowRef<ServerEvents['TaskQueueStatus'] | undefined>
  connection: Ref<boolean>
  revision: Ref<number>
  refreshLibraries: () => Promise<void>
  refreshSettings: () => Promise<void>
}> = Symbol('admin')

export function writesUnavailable(global: boolean | undefined, local = true) {
  if (global === false) return t('adminGlobalOff')
  if (global !== true) return t('adminGlobalUnknown')
  return local ? '' : t('adminLibraryReadOnly')
}

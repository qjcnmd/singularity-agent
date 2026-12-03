export const APP_NAME = 'Singularity'
export const APP_SCHEME = 'singularity'
export const APP_ENTRY = `${APP_SCHEME}://app/`
export const HOME_ENV_VAR = 'SINGULARITY_HOME'
export const DATA_DIR_NAME = '.singularity'
export const BACKEND_BINARY = 'singularity.exe'

export const IPC_CHANNELS = {
  rpc: 'desktop:rpc',
  theme: 'desktop:theme',
  connect: 'desktop:connect',
  frame: 'desktop:frame',
  flushPersistence: 'desktop:flush-persistence',
  persistenceFlushed: 'desktop:persistence-flushed',
} as const

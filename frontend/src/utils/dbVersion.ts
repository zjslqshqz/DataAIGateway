/** MySQL READ ONLY transactions need 5.6.5+; MariaDB needs 10.0+ (interfaces §47.4). */
export function mysqlLacksReadonlyTxn(version: string): boolean {
  const leading = version.trim().split(/[-+]/)[0]
  const m = /^(\d+)\.(\d+)\.(\d+)/.exec(leading)
  if (!m) return false
  const [major, minor, patch] = [Number(m[1]), Number(m[2]), Number(m[3])]
  if (/mariadb/i.test(version)) return major < 10
  return major < 5 || (major === 5 && (minor < 6 || (minor === 6 && patch < 5)))
}

#!/bin/sh
# Состояние синхронизации MEGAcmd для topbar (Windows): пишет одну строку в файл $1
#   transfers percent bad pending server downloads uploads
# transfers — сколько передач идёт; percent — общий процент (загрузка и выгрузка вместе, целое);
# bad — синков на паузе, выключенных или с ошибкой; pending — синков, которые ещё сверяются;
# server — 1, если mega-cmd-server запущен; downloads / uploads — сколько из передач скачивается
# и сколько отправляется (по ним панель выбирает значок направления).
# Пока идёт передача — раз в 3 с, иначе раз в 30 с. Сервер не будим: любая команда mega-*
# запустила бы его, поэтому без сервера команды не вызываются.
# Запускает панель через wsl.exe; второй экземпляр сразу выходит (flock).
out="$1"
[ -n "$out" ] || { echo "usage: $0 <status file>" >&2; exit 2; }
exec 9>"${XDG_RUNTIME_DIR:-/tmp}/topbar-mega-status.lock"
flock -n 9 || exit 0

sample() {
  if ! pgrep -x mega-cmd-server >/dev/null 2>&1; then
    echo "0 0 0 0 0 0 0"
    return
  fi
  # Строка итога: «NUM_D DONE UNIT TOTAL UNIT PCT% NUM_U DONE UNIT TOTAL UNIT PCT%».
  # Сервер иногда подмешивает строки «[... cmd ERR ...]» — берём строку с двумя знаками %.
  sum=$(mega-transfers --summary 2>/dev/null | grep -E '%.*%' | tail -n 1)
  syncs=$(mega-sync --output-cols=RUN_STATE,STATUS,ERROR 2>/dev/null | grep -v -E '^\[|^RUN_STATE')
  echo "$sum" | awk -v syncs="$syncs" '
  function bytes(v, u) {
    if (u == "KB") return v * 1024
    if (u == "MB") return v * 1048576
    if (u == "GB") return v * 1073741824
    if (u == "TB") return v * 1099511627776
    return v
  }
  { nd = $1; nu = $7; n = $1 + $7; done = bytes($2, $3) + bytes($8, $9); total = bytes($4, $5) + bytes($10, $11) }
  END {
    pct = (total > 0) ? int(done * 100 / total) : 0
    bad = 0; pending = 0
    k = split(syncs, L, "\n")
    for (i = 1; i <= k; i++) {
      if (L[i] == "") continue
      split(L[i], f, " ")
      if (f[1] != "Running" || (f[3] != "" && f[3] != "NO")) bad++
      else if (f[2] != "Synced") pending++
    }
    printf "%d %d %d %d 1 %d %d\n", n, pct, bad, pending, nd, nu
  }'
}

while :; do
  line=$(sample)
  printf '%s\n' "$line" > "$out.tmp" && mv -f "$out.tmp" "$out"
  case "$line" in
    0\ *) sleep 30 ;;
    *) sleep 3 ;;
  esac
done

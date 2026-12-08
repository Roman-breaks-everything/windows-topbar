#!/bin/sh
# Окно «что синкается» для клика по модулю mega в topbar (Windows).
# Раз в 2 с: синки, текущие передачи и итог. Команды mega-* работают, только пока окно открыто.
printf '\033]0;MEGA — синхронизация\007'
trap 'printf "\033[?25h"; exit 0' INT TERM
printf '\033[?25l'
printf 'Загружаю…\n'   # первые ответы mega-* идут несколько секунд
while :; do
  out=$(
    echo "Синки"
    mega-sync --output-cols=LOCALPATH,REMOTEPATH,RUN_STATE,STATUS,ERROR --path-display-size=45 2>/dev/null | grep -v '^\['
    echo
    echo "Передачи"
    # Без колонки TYPE (её стрелки консольный шрифт рисует квадратами) и пути в облаке — влезает в 80 колонок.
    t=$(mega-transfers --show-syncs --limit=15 --path-display-size=45 --output-cols=SOURCEPATH,PROGRESS,STATE 2>/dev/null | grep -v '^\[')
    if [ -n "$t" ]; then echo "$t"; else echo "  нет"; fi
    echo
    mega-transfers --summary 2>/dev/null | grep -v '^\['
    echo
    echo "$(date +%H:%M:%S) · обновление раз в 2 с · Ctrl+C или закрыть окно — выход"
  )
  printf '\033[H\033[2J%s\n' "$out"
  sleep 2
done

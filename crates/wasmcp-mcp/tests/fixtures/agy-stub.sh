#!/bin/sh
# Stands in for the `agy` CLI in tests. Writes its arguments to `args.txt` in the working
# directory and answers in the format of agy 1.5. The prompt selects the case.
if [ "$1" = "models" ]; then
    echo "Fetching available models..."
    printf 'stub-low\tStub (Low)\nstub-high\tStub (High)\n'
    exit 0
fi
: > args.txt
for arg in "$@"; do
    printf '%s\n' "$arg" >> args.txt
    case "$arg" in --print=*) prompt="${arg#--print=}" ;; esac
done
id="60253889-8786-41b3-9ec2-ec958823f4d3"
usage='"usage":{"input_tokens":10,"output_tokens":2,"thinking_tokens":1,"total_tokens":12}'
case "$prompt" in
    CASE-denied)
        echo 'no output produced' >&2
        printf '%s\n' "{\"conversation_id\":\"$id\",\"status\":\"SUCCESS\",\"response\":\"\",$usage,\"denied_actions\":[{\"action\":\"read_file\",\"display_name\":\"ReadFile\"}]}"
        ;;
    CASE-timeout)
        printf '%s\n' "{\"conversation_id\":\"$id\",\"status\":\"ERROR\",\"response\":\"\",$usage}"
        exit 3
        ;;
    CASE-fail)
        echo 'error: something went wrong' >&2
        exit 1
        ;;
    CASE-secret) printf '%s\n' "{\"conversation_id\":\"$id\",\"status\":\"SUCCESS\",\"response\":\"set password=hunter2\"}" ;;
    CASE-noisy)
        head -c 100000 /dev/zero | tr '\0' x >&2
        printf '%s\n' "{\"conversation_id\":\"$id\",\"status\":\"SUCCESS\",\"response\":\"pong\"}"
        ;;
    CASE-large) head -c 2000000 /dev/zero | tr '\0' x ;;
    CASE-slow)
        sleep 3
        printf '%s\n' "{\"conversation_id\":\"$id\",\"status\":\"SUCCESS\",\"response\":\"slow\"}"
        ;;
    CASE-status) printf '%s\n' "{\"conversation_id\":\"$id\",\"status\":\"ERROR\",\"response\":\"\"}" ;;
    CASE-garbage) echo 'not json' ;;
    *) printf '%s\n' "{\"conversation_id\":\"$id\",\"status\":\"SUCCESS\",\"response\":\"pong\\n\",\"num_turns\":1,$usage}" ;;
esac

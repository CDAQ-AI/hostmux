# Many machines

hostmux has no controller for a fleet. Each machine is set up by itself, from a file of answers that can be the same on all of them, by whatever you use already: SSH, or a tool such as Ansible.

What makes that work:

- **One file serves machines of different kinds.** Prices are given for each GPU model, and a model that a machine does not have is no error. A machine's number on a marketplace is read from the machine.
- **No key is in the file.** It names the file or the variable that each key is read from.
- **`setup --answers <file> --yes` asks nothing.** It accepts only the risks that the file names. If the plan has another one, it stops before it changes anything and exits with `4`.
- **Running it again changes nothing that is done.** A run that was stopped goes on.
- **`check`, `status` and `verify` print JSON** with `--json`.

| Exit status | What it means for a script |
| --- | --- |
| `0` | It is as you asked |
| `1` | Something failed or cannot be told. Look at this machine before you go on with the others |
| `2` | The command line is wrong |
| `3` | This build cannot do that |
| `4` | A person has to decide or do something on this machine |

## The files

[Setup](setup.md#answers-from-a-file) says what is in the answers file. For these examples it is `answers.yaml`, and it reads the key from `/root/vast-key`:

```yaml
format: 1
marketplaces:
  vast:
    listing: later
    keys:
      coordinator:
        file: /root/vast-key
```

Look at the plan of one machine of each kind first, and write the risks that you accept into the file by their ids. A `--yes` for a fleet is a yes to plans that nobody reads.

The file has to belong to root or to you, and nobody else may be able to write to it.

## Over SSH

`hosts` has one machine on each line. hostmux is installed on each of them, and root can log in with a key:

```sh
while read -r host; do
    scp -q answers.yaml "root@$host:/root/answers.yaml" &&
        ssh -n "root@$host" 'chmod 600 /root/answers.yaml &&
            hostmux setup --answers /root/answers.yaml --yes'
    code=$?
    echo "$host: $code"
    [ "$code" -eq 0 ] || [ "$code" -eq 4 ] || break
done < hosts
```

It goes on after a `4`, which concerns that machine alone, and stops at anything else. Copy a marketplace's key the same way, in a file that only root can read, and remove it from your own computer. Never give it on a command line: others can see that.

## With Ansible

```yaml
- hosts: gpu_hosts
  become: true
  serial: 1
  tasks:
    - name: Put the answers there
      ansible.builtin.copy:
        src: answers.yaml
        dest: /root/answers.yaml
        owner: root
        group: root
        mode: "0600"

    - name: Put the key there, from the vault
      ansible.builtin.copy:
        content: "{{ vast_coordinator_key }}"
        dest: /root/vast-key
        owner: root
        group: root
        mode: "0600"
      no_log: true

    - name: Set hostmux up
      ansible.builtin.command: hostmux setup --answers /root/answers.yaml --yes
      register: setup
      changed_when: "'Nothing is missing' not in setup.stdout"
      failed_when: setup.rc not in [0, 4]

    - name: See how it stands
      ansible.builtin.command: hostmux status --json
      register: status
      changed_when: false
      until: status.rc in [0, 4]
      retries: 12
      delay: 10
      failed_when: status.rc not in [0, 4]
```

`serial: 1` does one machine after the other, so a mistake in the file stops at the first. As over SSH, a `4` concerns that machine alone, and the play goes on. A coordinator that has just started gives no answer before its first look has ended, which can take a minute, and `status` exits with `1` until then. So the last task asks again for up to two minutes.

## Looking after them

```sh
for try in 1 2 3 4 5 6 7 8 9 10 11 12; do
    answer=$(ssh -n "root@$host" hostmux status --json)
    code=$?
    [ "$code" -eq 1 ] || break
    sleep 10
done
printf '%s\n' "$answer"
```

It asks again after a `1`, which a coordinator that has just started gives for up to a minute.

`status` in the answer is `ready`, `needs_attention` or `failed`, and `problems` says why. An [alert command](status.md) on each machine tells you without being asked.

`hostmux repair --yes` puts back what somebody undid. [`hostmux upgrade --yes`](upgrade.md) moves to the newest release, once there is one, and `--to <version>` keeps all machines at the same. Do one machine first, and look at it for a while.

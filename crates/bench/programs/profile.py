# Where a program is, and what its instructions do, without `perf`. It stops the
# program at many moments, and follows it for 700 instructions each time.
# That is good for the kinds of instructions. The share of a function can be
# far too high, if a long loop starts at one of these moments.
#
#   NAME=lexer ARGS="" gdb -q -batch -x profile.py target/release/lexer
import gdb, collections, subprocess, os
gdb.execute('set pagination off'); gdb.execute('set confirm off'); gdb.execute('set breakpoint pending on')
gdb.execute('handle SIGINT stop nopass',to_string=True)
gdb.execute('starti '+os.environ['ARGS']+' > /dev/null 2>&1',to_string=True)
pid=gdb.selected_inferior().pid
fn=collections.Counter(); kind=collections.Counter(); inf=collections.Counter(); n=0; memo={}
for r in range(int(os.environ.get('ROUNDS','40'))):
    p=subprocess.Popen(['sh','-c',f'sleep 0.006; kill -INT {pid}'])
    try: gdb.execute('continue',to_string=True)
    except gdb.error: break
    p.wait()
    if not gdb.selected_inferior().pid: break
    a=gdb.selected_frame().architecture()
    for _ in range(700):
        pc=int(gdb.parse_and_eval('$pc'))
        if pc not in memo:
            s=a.disassemble(pc)[0]['asm']; b=gdb.execute(f'info symbol {pc}',to_string=True).split(' + ')[0].split(' in ')[0].strip()
            memo[pc]=(s,b)
        s,b=memo[pc]; op=s.split()[0]; n+=1; fn[b]+=1
        if op.startswith('rep'): k='copies of memory'
        elif '(%rbp)' in s:
            tail=s.rstrip().endswith('(%rbp)')
            k='write to the frame' if tail and op.startswith('mov') and op!='movzbl' else 'read of the frame'
        elif op in('call','ret','push','pop','leave') : k='calls'
        elif '%gs' in s: k='calls'
        elif op.startswith('j'): k='jump'
        elif op.startswith(('div','idiv')): k='division'
        elif op=='mov' and '(' not in s: k='move'
        elif '(' in s: k='other memory'
        else: k='other'
        kind[k]+=1
        try: gdb.execute('stepi',to_string=True)
        except gdb.error: break
print('##',os.environ['NAME'],n,'instructions')
print('  ',', '.join(f'{k} {100*v/n:.0f} %' for k,v in kind.most_common()))
print('  ',', '.join(f'{k} {100*v/n:.0f} %' for k,v in fn.most_common(11)))
try: gdb.execute('kill',to_string=True)
except gdb.error: pass

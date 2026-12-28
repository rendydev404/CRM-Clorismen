import { useMutation, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api } from '@/api/client'
import type { Me } from '@/api/types/Me'
import { Button, Field, Input } from '@/ui'

export default function Login() {
  const client = useQueryClient()
  const [email, setEmail] = useState('')
  const [password, setPassword] = useState('')
  const [show, setShow] = useState(false)
  const login = useMutation({ mutationFn: () => api.post<Me>('/auth/login', { email, password }), onSuccess: (me) => client.setQueryData(['me'], me) })
  return (
    <main className="grid min-h-dvh place-items-center bg-linear-to-br from-(--bar-from) to-(--bar-to) p-5">
      <form
        className="card w-full max-w-[400px] p-7 sm:p-9"
        onSubmit={(e) => {
          e.preventDefault()
          login.mutate()
        }}
      >
        <div className="mb-6 flex items-end justify-center gap-2">
          <img src="/logo.png" alt="Clorismen" className="h-12 w-auto dark:hidden" />
          <img src="/logo-putih.png" alt="Clorismen" className="hidden h-12 w-auto dark:block" />
          <span className="mb-1 rounded bg-soft px-1.5 py-0.5 text-[11.5px] font-bold text-brand-ink">CRM</span>
        </div>
        <h1 className="mb-5 text-center text-[19px]">Masuk ke CRM</h1>
        <div className="grid gap-4">
          <Field label="Email">{(p) => <Input type="email" required autoFocus autoComplete="username" value={email} onChange={(e) => setEmail(e.target.value)} {...p} />}</Field>
          <Field label="Kata sandi">
            {(p) => (
              <div className="relative">
                <Input type={show ? 'text' : 'password'} required autoComplete="current-password" className="pr-24" value={password} onChange={(e) => setPassword(e.target.value)} {...p} />
                <button type="button" onClick={() => setShow(!show)} className="absolute inset-y-0 right-1 px-3 text-[12.5px] font-semibold text-muted hover:text-ink">
                  {show ? 'Sembunyi' : 'Tampilkan'}
                </button>
              </div>
            )}
          </Field>
          {login.isError && (
            <p role="alert" className="text-[13.5px] font-medium text-bad">
              {login.error.message}
            </p>
          )}
          <Button type="submit" tone="main" busy={login.isPending} className="min-h-11">
            {login.isPending ? 'Memeriksa…' : 'Masuk'}
          </Button>
        </div>
      </form>
    </main>
  )
}

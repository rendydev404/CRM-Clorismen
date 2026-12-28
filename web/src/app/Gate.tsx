import { useQuery } from '@tanstack/react-query'
import { lazy, Suspense } from 'react'
import { meQuery } from '@/api/me'
import { ErrorBox } from '@/ui'
import { Shell } from './Shell'

const Login = lazy(() => import('@/pages/Login'))

/** Belum masuk: layar masuk di alamat yang sama, jadi setelah masuk langsung kembali ke halaman yang dituju. */
export function Gate() {
  const me = useQuery(meQuery)
  if (me.isPending) return null
  if (me.isError) {
    return (
      <div className="mx-auto max-w-lg p-6 pt-24">
        <ErrorBox error={me.error} retry={() => me.refetch()} />
      </div>
    )
  }
  return me.data ? (
    <Shell />
  ) : (
    <Suspense>
      <Login />
    </Suspense>
  )
}

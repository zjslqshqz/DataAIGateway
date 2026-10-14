import axios, { type AxiosInstance, type AxiosRequestConfig, type InternalAxiosRequestConfig } from 'axios'
import { message } from 'ant-design-vue'
import { getToken, removeToken } from '@/utils/auth'
import i18n from '@/locales'
import type { ApiResponse } from '@/types/api'

const t = (key: string) => i18n.global.t(key)

const instance: AxiosInstance = axios.create({
  baseURL: import.meta.env.VITE_API_BASE_URL || '/api/v1',
  timeout: 30000,
})

instance.interceptors.request.use((config: InternalAxiosRequestConfig) => {
  const token = getToken()
  if (token) {
    config.headers.Authorization = `Bearer ${token}`
  }
  return config
})

instance.interceptors.response.use(
  (response) => {
    const res = response.data as ApiResponse<unknown>
    // 非统一响应体（如 CSV 导出）原样返回
    if (res == null || typeof res.code !== 'number') {
      return response.data
    }
    if (res.code === 0) {
      return res.data
    }
    message.error(res.message || t('error.requestFailed'))
    return Promise.reject(new Error(res.message || t('error.requestFailed')))
  },
  (error) => {
    const status = error?.response?.status
    if (status === 401) {
      removeToken()
      message.error(t('error.unauthorized'))
      const redirect = encodeURIComponent(window.location.pathname + window.location.search)
      if (!window.location.pathname.startsWith('/login')) {
        window.location.href = `/login?redirect=${redirect}`
      }
    } else if (status === 403) {
      message.error(t('error.forbidden'))
    } else {
      message.error(error?.response?.data?.message || error.message || t('error.network'))
    }
    return Promise.reject(error)
  },
)

export function request<T = unknown>(config: AxiosRequestConfig): Promise<T> {
  // 响应拦截器已把 { code, data, message } 解包为 data，这里对齐类型
  return instance.request(config) as unknown as Promise<T>
}

export default instance

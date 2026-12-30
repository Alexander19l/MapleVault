import { query } from '../database/db';
import { validateLocalServiceUrl } from '../security/validators';

export type AIProviderId = 'anthropic_haiku' | 'gemini_flash';

export const ALLOWED_AI_PROVIDERS: readonly AIProviderId[] = [
  'anthropic_haiku',
  'gemini_flash'
];

export const DEFAULT_AI_MODEL: Record<AIProviderId, string> = {
  anthropic_haiku: 'claude-haiku-4-5',
  gemini_flash: 'gemini-2.5-flash-lite'
};

export const DEFAULT_AI_URL: Record<AIProviderId, string> = {
  anthropic_haiku: 'https://api.anthropic.com',
  gemini_flash: 'https://generativelanguage.googleapis.com'
};

export interface AISettings {
  provider: AIProviderId;
  model: string;
  url: string;
  temperature: number;
  contextLimit: number;
  maxTokens: number;
  enabled: boolean;
}

const DEFAULT_SETTINGS: AISettings = {
  provider: 'gemini_flash',
  model: DEFAULT_AI_MODEL.gemini_flash,
  url: DEFAULT_AI_URL.gemini_flash,
  temperature: 0.1,
  contextLimit: 8192,
  maxTokens: 512,
  enabled: false
};

export function normalizeAIProvider(raw: unknown): AIProviderId {
  if (raw === undefined || raw === null || String(raw).trim() === '') {
    return 'gemini_flash';
  }
  const value = String(raw).trim().toLowerCase();
  if (value === 'anthropic_haiku' || value === 'gemini_flash') {
    return value;
  }
  throw new Error(`Proveedor de IA no soportado: ${raw}. Permitidos: anthropic_haiku, gemini_flash.`);
}

export function validateAIProviderUrl(provider: AIProviderId, rawUrl: unknown): { valid: boolean; url: string; reason?: string } {
  const candidate = typeof rawUrl === 'string' && rawUrl.trim().length > 0
    ? rawUrl.trim()
    : DEFAULT_AI_URL[provider];

  let parsed: URL;
  try {
    parsed = new URL(candidate);
  } catch {
    return { valid: false, url: '', reason: 'URL de proveedor de IA malformada.' };
  }

  if (parsed.username || parsed.password) {
    return { valid: false, url: '', reason: 'No se permiten credenciales embebidas en la URL.' };
  }

  const expectedHost = provider === 'anthropic_haiku'
    ? 'api.anthropic.com'
    : 'generativelanguage.googleapis.com';
  const host = parsed.hostname.toLowerCase();
  const pathOk = parsed.pathname === '' || parsed.pathname === '/';
  if (parsed.protocol === 'https:' && host === expectedHost && pathOk && !parsed.search) {
    return { valid: true, url: `https://${expectedHost}` };
  }

  if (process.env.NODE_ENV === 'test' || process.env.MAPLEVAULT_ALLOW_LOCAL_LLM_TEST_URL === '1') {
    const localCheck = validateLocalServiceUrl(candidate);
    if (localCheck.valid) {
      return localCheck;
    }
  }

  return {
    valid: false,
    url: '',
    reason: `URL no permitida para ${provider}. Solo se acepta https://${expectedHost}.`
  };
}

export async function getAISettings(): Promise<AISettings> {
  const rows = await query.all('SELECT key, value FROM ai_settings');
  const rawMap: Record<string, unknown> = {};

  rows.forEach((row: any) => {
    try {
      rawMap[row.key] = JSON.parse(row.value);
    } catch {
      // ignore parse errors
    }
  });

  const storedProvider = rawMap.provider;
  if (storedProvider !== 'anthropic_haiku' && storedProvider !== 'gemini_flash') {
    return { ...DEFAULT_SETTINGS };
  }

  const provider: AIProviderId = storedProvider;
  const model = typeof rawMap.model === 'string' && rawMap.model.trim()
    ? rawMap.model.trim()
    : DEFAULT_AI_MODEL[provider];
  const url = typeof rawMap.url === 'string' && rawMap.url.trim()
    ? rawMap.url.trim()
    : DEFAULT_AI_URL[provider];

  return {
    provider,
    model,
    url,
    temperature: typeof rawMap.temperature === 'number' ? rawMap.temperature : DEFAULT_SETTINGS.temperature,
    contextLimit: typeof rawMap.contextLimit === 'number' ? rawMap.contextLimit : DEFAULT_SETTINGS.contextLimit,
    maxTokens: typeof rawMap.maxTokens === 'number' ? rawMap.maxTokens : DEFAULT_SETTINGS.maxTokens,
    enabled: Boolean(rawMap.enabled)
  };
}

export const getAiSettings = getAISettings;

export async function setAISettings(newSettings: Partial<AISettings>): Promise<void> {
  const current = await getAISettings();
  const provider = newSettings.provider !== undefined
    ? normalizeAIProvider(newSettings.provider)
    : current.provider;
  const providerChanged = provider !== current.provider;

  const model = typeof newSettings.model === 'string' && newSettings.model.trim()
    ? newSettings.model.trim()
    : providerChanged ? DEFAULT_AI_MODEL[provider] : current.model;
  if (!/^[A-Za-z0-9._:-]{1,80}$/.test(model)) {
    throw new Error('El nombre del modelo contiene caracteres no permitidos.');
  }

  const candidateUrl = newSettings.url !== undefined
    ? newSettings.url
    : providerChanged ? DEFAULT_AI_URL[provider] : current.url;
  const validatedUrl = validateAIProviderUrl(provider, candidateUrl);
  if (!validatedUrl.valid) {
    throw new Error(validatedUrl.reason || 'URL no válida.');
  }

  // Never persist apiKey in SQLite `ai_settings`!
  const sanitizedSettings: AISettings = {
    provider,
    model,
    url: validatedUrl.url,
    temperature: Math.min(Math.max(Number(newSettings.temperature ?? current.temperature) || 0.1, 0), 1),
    contextLimit: Math.min(Math.max(Math.trunc(Number(newSettings.contextLimit ?? current.contextLimit) || 8192), 512), 32768),
    maxTokens: Math.min(Math.max(Math.trunc(Number(newSettings.maxTokens ?? current.maxTokens) || 512), 64), 4096),
    enabled: Boolean(newSettings.enabled ?? current.enabled)
  };

  for (const [key, settingValue] of Object.entries(sanitizedSettings)) {
    const value = JSON.stringify(settingValue);
    await query.run(
      `INSERT INTO ai_settings (key, value, updated_at) VALUES (?, ?, CURRENT_TIMESTAMP)
       ON CONFLICT(key) DO UPDATE SET value=excluded.value, updated_at=CURRENT_TIMESTAMP`,
      [key, value]
    );
  }
}

export async function resetAISettings(): Promise<void> {
  await query.run('DELETE FROM ai_settings');
}

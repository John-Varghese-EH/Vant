import { useState, useEffect, useCallback, useRef } from 'react';
import { sendChatMessage, stopChatGeneration, generateImagePrompt, ChatChunk, ChatMessage, safeListen } from '../lib/tauri';

export interface LocalChatMessage {
  id: string;
  role: 'user' | 'assistant' | 'system';
  content: string;
  thinking?: string;
  images?: string[];
  timestamp: string;
  isError?: boolean;
}

export function useChat() {
  const [messages, setMessages] = useState<LocalChatMessage[]>([]);
  const [isStreaming, setIsStreaming] = useState(false);
  const messagesRef = useRef<LocalChatMessage[]>([]);
  messagesRef.current = messages;

  useEffect(() => {
    const unlisten = safeListen<ChatChunk & { error?: string; message?: { content?: string; thinking?: string } }>('chat-chunk', (event) => {
      const { message, done, error } = event.payload;

      if (error) {
        setMessages((prev) => {
          const filtered = prev.filter((m) => m.id !== 'current-stream');
          return [
            ...filtered,
            {
              id: `error-${Date.now()}`,
              role: 'assistant',
              content: error,
              timestamp: new Date().toISOString(),
              isError: true,
            },
          ];
        });
        setIsStreaming(false);
        return;
      }

      const contentChunk = message?.content || '';
      const thinkingChunk = message?.thinking || '';

      if (contentChunk || thinkingChunk) {
        setMessages((prev) => {
          const lastMsg = prev[prev.length - 1];
          if (lastMsg && lastMsg.role === 'assistant' && lastMsg.id === 'current-stream') {
            const newMessages = [...prev];
            newMessages[newMessages.length - 1] = {
              ...lastMsg,
              content: lastMsg.content + contentChunk,
              thinking: (lastMsg.thinking || '') + thinkingChunk,
            };
            return newMessages;
          } else {
            return [
              ...prev,
              {
                id: 'current-stream',
                role: 'assistant',
                content: contentChunk,
                thinking: thinkingChunk || undefined,
                timestamp: new Date().toISOString(),
              },
            ];
          }
        });
      }

      if (done) {
        setMessages((prev) => {
          const lastMsg = prev[prev.length - 1];
          if (lastMsg && lastMsg.id === 'current-stream') {
            const newMessages = [...prev];
            newMessages[newMessages.length - 1] = {
              ...lastMsg,
              id: `assistant-${Date.now()}`,
            };
            return newMessages;
          }
          return prev;
        });
        setIsStreaming(false);
      }
    });

    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  const sendMessage = useCallback(
    async (
      content: string,
      model?: string,
      options?: { systemPrompt?: string; temperature?: number; think?: string }
    ) => {
      const tempId = `user-${Date.now()}`;
      const userMsg: LocalChatMessage = {
        id: tempId,
        role: 'user',
        content,
        timestamp: new Date().toISOString(),
      };

      const historyPayload: ChatMessage[] = [
        ...messagesRef.current
          .filter((m) => !m.isError && m.content.trim().length > 0)
          .slice(-16)
          .map((m) => ({ role: m.role, content: m.content })),
        { role: 'user', content },
      ];

      setMessages((prev) => [...prev, userMsg]);
      setIsStreaming(true);

      try {
        await sendChatMessage(content, model, {
          messages: historyPayload,
          system_prompt: options?.systemPrompt,
          temperature: options?.temperature,
          think: options?.think,
        });
      } catch (err: any) {
        console.error('Failed to send chat message:', err);
        const errText =
          typeof err === 'string'
            ? err
            : err?.message || 'Failed to communicate with the Host AI Engine.';
        setMessages((prev) => {
          const filtered = prev.filter((m) => m.id !== 'current-stream');
          // Avoid duplicating if chat-chunk error event already inserted this error
          const last = filtered[filtered.length - 1];
          if (last?.isError) return filtered;
          return [
            ...filtered,
            {
              id: `error-${Date.now()}`,
              role: 'assistant',
              content: errText,
              timestamp: new Date().toISOString(),
              isError: true,
            },
          ];
        });
        setIsStreaming(false);
      }
    },
    []
  );

  const stopGeneration = useCallback(async () => {
    try {
      await stopChatGeneration();
    } catch (err) {
      console.error('Failed to stop generation:', err);
    } finally {
      setMessages((prev) => {
        const lastMsg = prev[prev.length - 1];
        if (lastMsg && lastMsg.id === 'current-stream') {
          const updated = [...prev];
          updated[updated.length - 1] = {
            ...lastMsg,
            id: `assistant-${Date.now()}`,
          };
          return updated;
        }
        return prev;
      });
      setIsStreaming(false);
    }
  }, []);

  const generateImage = useCallback(async (prompt: string, model?: string) => {
    const userMsg: LocalChatMessage = {
      id: `user-${Date.now()}`,
      role: 'user',
      content: `/imagine ${prompt}`,
      timestamp: new Date().toISOString(),
    };
    setMessages((prev) => [...prev, userMsg]);
    setIsStreaming(true);
    try {
      const images = await generateImagePrompt(prompt, model);
      setMessages((prev) => [
        ...prev,
        {
          id: `assistant-${Date.now()}`,
          role: 'assistant',
          content: `Generated ${images.length} image${images.length === 1 ? '' : 's'} for "${prompt}"`,
          images,
          timestamp: new Date().toISOString(),
        },
      ]);
    } catch (err: any) {
      const errText =
        typeof err === 'string'
          ? err
          : err?.message || 'Image generation failed on the Host AI Engine.';
      setMessages((prev) => [
        ...prev,
        {
          id: `error-${Date.now()}`,
          role: 'assistant',
          content: errText,
          timestamp: new Date().toISOString(),
          isError: true,
        },
      ]);
    } finally {
      setIsStreaming(false);
    }
  }, []);

  const clearMessages = useCallback(() => {
    setMessages([]);
    setIsStreaming(false);
  }, []);

  return { messages, sendMessage, stopGeneration, generateImage, isStreaming, clearMessages };
}

# Chat

[← Back to the README](../README.md)

Everyone in an organization can chat at `/chat`, without a key, with the models and MCP tools they have access to. Their limits apply, and requests are logged under the name *Chat*, counted to the person, the organization, and the team that pays. People in several teams choose that team next to the model ([more](organizations.md#whose-key-is-it)).

- **Tools** are switched on per server. Ones that say they only read run by themselves. Others ask first, each time or once per chat.
- **Attachments** are added with the paperclip, by pasting, or by dropping them in the chat: pictures, PDFs, and any kind of text file. Text works with every model. Pictures need a model that can see, and PDFs one whose provider takes them, such as OpenAI, Anthropic or OpenRouter. Pictures are made smaller first, which also removes hidden details such as where they were taken.
- **History** is private: nobody else can open it in OpnRelAI, administrators included. It is stored unencrypted in Postgres until it is deleted. If saving content is on, the messages are also in the request logs, where administrators can read them.
- **Temporary chats** are not stored. If saving content is on, their messages are still in the request logs.
- **Long chats** are compacted at 80% of what the model can read, or when you choose to by clicking the context: the model summarizes the older messages, and gets the summary in place of them from then on. You can still read them. It costs one request, and works with any model.
- **Context** is shown as a share when the provider or LiteLLM's list says how much a model can read, and as a number of tokens otherwise. Ollama decides this when it loads a model, so the real number is known after the first reply.
- **Thinking** can be set to a level, or switched on and off, if the provider says what the model can do. Ollama and OpenRouter do. It is not offered for other models.

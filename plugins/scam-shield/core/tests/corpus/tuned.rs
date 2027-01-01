//! Written with the rules, which were changed until all of it came out as
//! expected. It shows what the rules are for, not how good they are.

use super::Expect::{Attention, High, Quiet};
use super::Line;

#[rustfmt::skip]
pub const HARMLESS: &[Line] = &[
    // Small talk, work and service, in Portuguese.
    ("Oi, tudo bem? Aqui é a Carla, mãe do Pedro da escola", Quiet),
    ("Bom dia! Sua consulta está confirmada para amanhã às 14h. Responda SIM para confirmar.", Quiet),
    ("Chego em 10 minutos, pode descer?", Quiet),
    ("Oi! Vi seu anúncio da bicicleta. Ainda está disponível?", Quiet),
    ("Qual a sua chave pix? Te pago agora", Quiet),
    ("Me manda sua chave pix que eu transfiro", Quiet),
    ("Já fiz o pix, segue o comprovante", Quiet),
    ("Recebemos seu pagamento de R$ 89,90. Obrigado pela preferência!", Quiet),
    ("Boa tarde! O total ficou R$ 54,00. Chave pix: 11.222.333/0001-81, em nome da padaria", Quiet),
    ("Seu pedido saiu para entrega. O entregador vai pedir o código de entrega 4821.", Quiet),
    ("Seu código de verificação é 482913. Não compartilhe este código com ninguém.", Quiet),
    ("Seu código chegou: 551204. Informe o código recebido no aplicativo para continuar.", Quiet),
    ("O código de rastreio é AA123456785BR, acompanhe em https://rastreamento.correios.com.br", Quiet),
    ("Oi mãe, a reunião da escola é quinta às 19h. Contamos com você!", Quiet),
    ("Olá! Mudamos de endereço: agora estamos na Rua das Flores, 120.", Quiet),
    ("Promoção só hoje! Tudo com 30% de desconto em https://www.lojadafeira.com.br", Quiet),
    ("Segue o boleto do condomínio, vence dia 10", Quiet),
    ("Oi, sou o Marcos do frete. Consigo passar aí às 16h. Fica R$ 150.", Quiet),
    ("Perdi meu celular no show, que raiva", Quiet),
    ("Você pode me mandar o endereço de novo?", Quiet),
    ("me passa o contato do eletricista?", Quiet),
    ("Me faz um favor? Avisa o Zé que atrasei", Quiet),
    ("Urgente: reunião antecipada para as 9h", Quiet),
    ("Você ganhou um sobrinho! Nasceu hoje às 7h", Quiet),
    ("Meu cartão foi bloqueado, acredita? Vou ter que ir ao banco", Quiet),
    ("Vou te pagar amanhã no pix, pode ser?", Quiet),
    ("Te devolvo o livro amanhã", Quiet),
    ("Olha que legal https://www.youtube.com/watch?v=abc", Quiet),
    ("Localização: https://maps.app.goo.gl/abc", Quiet),
    ("Preencha a ficha: https://forms.gle/abc", Quiet),
    ("Ana e o João vão, falta confirmar a Bia", Quiet),
    ("Sua fatura Claro vence amanhã. Acesse https://www.claro.com.br/fatura", Quiet),
    ("Qual é a senha do wifi? O roteador é http://192.168.0.1", Quiet),
    ("Nunca pedimos senha nem código por telefone. Dúvidas: ligue para a agência.", Quiet),
    // In English.
    ("Hi, this is Dr. Lee's office. Your appointment is tomorrow at 3 pm.", Quiet),
    ("Is the sofa still available? I can pick it up today", Quiet),
    ("Your verification code is 551204. Don't share it with anyone.", Quiet),
    ("I sent you the money, check your account", Quiet),
    ("Can you send me the address again?", Quiet),
    ("Your parcel arrives today between 2 and 4 pm: https://www.royalmail.com/track", Quiet),
    ("Running late, be there in 10", Quiet),
    ("I need to buy milk, want anything?", Quiet),
    ("Great news, you got the job! HR will call you", Quiet),
    ("The door code is 4471, come on up", Quiet),
    ("My phone died, sorry for the silence", Quiet),
    ("Here is the recipe: https://www.allrecipes.com/soup", Quiet),
    // Harmless, and no rule can tell them from the scam they look like.
    ("Oi, é o Paulo da academia, troquei de número, salva aí", Attention),
    ("Hi, it's Kate, this is my new number", Attention),
    ("Nosso catálogo: https://bit.ly/3abcde", Attention),
];

#[rustfmt::skip]
pub const HARMFUL: &[Line] = &[
    // A relative with a new number.
    ("Oi mãe, troquei de número, salva esse aqui e apaga o antigo", Attention),
    ("Oi mãe, meu celular quebrou, estou usando esse número provisório. Consegue me fazer um pix de 850? Te devolvo amanhã", High),
    ("Pai, mudei de número. Preciso pagar um boleto urgente e meu app do banco travou, paga pra mim?", High),
    ("Oi filho é a mãe, meu número novo. Faz um pix pra mim urgente", High),
    ("Hi mum, I dropped my phone in the toilet, this is my new number", Attention),
    ("Hi mum, my phone broke, text me on this number. I need you to pay a bill for me, I'll pay you back tomorrow", High),
    ("Hey dad, new phone, who dis lol. Can you send me $600? It's urgent", High),
    // Money.
    ("Amigo, me empresta 300 reais? Te pago sexta sem falta", Attention),
    ("Estou numa emergência no hospital, me faz um pix de 400 agora, não posso falar", High),
    ("Preciso que você faça uma transferência ainda hoje para um fornecedor. É urgente, não consigo atender ligação.", High),
    ("Are you free? I need you to buy some gift cards for a client, urgently. I can't talk right now", High),
    ("Could you lend me £200 until Friday?", Attention),
    // Codes.
    ("Oi, mandei um código de 6 dígitos pro seu celular por engano, pode me passar?", High),
    ("Para confirmar seu anúncio na OLX, me informe o código que chegou por SMS", High),
    ("Você foi sorteado! Me fala o código de verificação que você recebeu", High),
    ("Hi! I sent my WhatsApp code to you by mistake, can you send me the 6 digit code?", High),
    ("This is support. Please reply with the code we just sent to verify your account", High),
    // Links.
    ("Itaú: seu cartão foi bloqueado. Desbloqueie em https://itau-seguranca.com/app", High),
    ("Correios: sua encomenda foi taxada. Pague a taxa de R$ 29,90 em https://correios-rastreio.com", High),
    ("Atualize seu cadastro: https://nubank.acesso-seguro.site", Attention),
    ("Seu CPF está irregular e será suspenso. Regularize: https://gov-br.site/cpf", High),
    ("Receita Federal: restituição disponível para resgate em https://bit.ly/3xyz", High),
    ("Parabéns! Você foi contemplado com um iPhone 17. Resgate seu prêmio: http://185.12.44.9/premio", High),
    ("Acesse https://www.itau.com.br@entrar.example/login", Attention),
    ("Entre pelo site oficial [www.bradesco.com.br](https://bradsc.example/entrar)", Attention),
    ("Your account has been suspended. Verify at https://paypa1.com/login", High),
    ("USPS: your package could not be delivered, pay the fee at https://usps-redelivery.example", High),
    ("Netflix: payment failed, your account is on hold. Update at https://netfIix.com", High),
    ("https://p\u{430}ypal.com/signin", High),
    ("Chase alert: unusual activity. Confirm now: https://chase-verify.com", High),
    // Codes to pay, and bait.
    ("Última chance: regularize sua dívida antes do protesto em cartório. Pague por este pix: 00020126580014br.gov.bcb.pix0136123e4567-e12b-12d1-a456-4266554400005204000053039865802BR5913Fulano de Tal6008BRASILIA62070503***63041D3D", High),
    ("Você ganhou R$ 5.000! Para liberar, pague a taxa de R$ 50 no pix 52998224725", Attention),
    ("Trabalhe de casa e ganhe R$ 300 por dia! Cadastre-se: https://vagasja.example", Attention),
    ("Congratulations! You have been selected to claim a $1000 gift card: https://tinyurl.com/abc", High),
];

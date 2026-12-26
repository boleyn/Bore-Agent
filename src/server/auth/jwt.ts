import jwt, { type JwtPayload } from "jsonwebtoken";

export type AuthTokenPayload = {
  sub: string;
  username: string;
};

export const verifyAuthToken = (token: string): JwtPayload & AuthTokenPayload => {
  const secret = process.env.JWT_SECRET;
  if (!secret) throw new Error("JWT_SECRET required");
  const decoded = jwt.verify(token, secret, { algorithms: ["HS256"] });
  return decoded as JwtPayload & AuthTokenPayload;
};

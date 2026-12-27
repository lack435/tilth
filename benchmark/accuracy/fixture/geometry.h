#pragma once
#include <memory>
#include <string>
#include <vector>

#define GEO_MAX_SIDES 64 //@ macro GEO_MAX_SIDES

namespace geo //@ namespace geo
{
class Renderer; //! forward Renderer
struct Bounds; //! forward Bounds
enum class Axis : int; //! forward Axis

using Scalar = double; //@ alias Scalar
typedef unsigned int VertexId; //@ alias VertexId
constexpr int kDefaultSides = 4; //@ constant kDefaultSides

enum class Axis : int { AxisX, AxisY }; //@ enum Axis
enum LegacyMode //@ enum LegacyMode
{
    MODE_FAST, //@ enumerator MODE_FAST
    MODE_EXACT = 4, //@ enumerator MODE_EXACT
};

struct Bounds //@ struct Bounds
{
    Scalar width = 0.0; //@ field width
    Scalar height{1.0}; //@ field height
    bool operator==(const Bounds& other) const; //@ operator operator==
};

template <typename T>
class Handle //@ class Handle
{
public:
    explicit Handle(T* raw) : raw_(raw) {} //@ constructor Handle
    T* Get() const { return raw_; } //@ method Get
    T& operator*() const { return *raw_; } //@ operator operator*

private:
    T* raw_ = nullptr; //@ field raw_
};

template <typename T>
T Lerp(T a, T b, Scalar t) { return a + (b - a) * t; } //@ function Lerp

class Shape //@ class Shape
{
public:
    friend class Renderer; //! use Renderer
    Shape(); //@ constructor Shape
    explicit Shape(std::string name); //@ constructor Shape
    virtual ~Shape(); //@ destructor ~Shape

    virtual Scalar Area() const = 0; //@ method Area
    virtual void Describe(std::string& out) const; //@ method Describe
    static int LiveShapes(); //@ method LiveShapes
    const std::string& Name() const { return name_; } //@ method Name
    std::vector<VertexId> CollectVertices(const Bounds& bounds, //@ method CollectVertices
                                          int limit = kDefaultSides) const;

protected:
    std::string name_; //@ field name_
    std::vector<std::unique_ptr<Shape>> children_; //@ field children_
    Renderer* renderer_ = nullptr; //@ field renderer_
    static int live_count_; //@ field live_count_
    int sides_[GEO_MAX_SIDES]; //@ field sides_

    struct Cache //@ struct Cache
    {
        bool dirty = true; //@ field dirty
    };
};

class Circle final : public Shape //@ class Circle
{
public:
    Scalar Area() const override; //@ method Area
    void Scale(Scalar factor); //@ method Scale

private:
    Scalar radius_ = 1.0; //@ field radius_
};

inline Scalar Square(Scalar v) { return v * v; } //@ function Square
Scalar TotalArea(const std::vector<Shape*>& shapes); //@ function TotalArea
} // namespace geo
